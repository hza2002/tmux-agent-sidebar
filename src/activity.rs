use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::tool_name::CanonicalTool;

const ACTIVITY_DIR_ENV: &str = "TMUX_AGENT_ACTIVITY_DIR";

#[derive(Debug, Clone, PartialEq)]
pub struct ActivityEntry {
    pub timestamp: String,
    pub tool: String,
    pub label: String,
}

impl ActivityEntry {
    /// Whether this entry's label is a shell command line. Only the tools whose
    /// label strategy is `Field("command")` qualify; every other label is a
    /// basename, a glob, a URL, or a paragraph, and painting command syntax
    /// onto it would be noise.
    pub fn is_command_tool(&self) -> bool {
        matches!(
            CanonicalTool::from_name(&self.tool),
            Some(CanonicalTool::Bash | CanonicalTool::PowerShell | CanonicalTool::Monitor)
        )
    }

    /// Colour class for the tool name, matched on the parsed vocabulary rather
    /// than on string literals: a name the vocabulary does not know (an MCP
    /// tool, a sentinel, a tool nobody has mapped) takes the MCP or the gray
    /// class, and adding a variant to [`CanonicalTool`] fails this match until
    /// its colour is decided.
    pub fn tool_color_class(&self) -> ToolColorClass {
        // MCP tool names arrive as `mcp__<server>__<tool>`; their variable
        // suffixes would otherwise fall through to the gray fallback.
        if self.tool.starts_with("mcp__") {
            return ToolColorClass::Network;
        }
        match CanonicalTool::from_name(&self.tool) {
            Some(
                CanonicalTool::Edit
                | CanonicalTool::Write
                | CanonicalTool::Patch
                | CanonicalTool::NotebookEdit
                | CanonicalTool::TodoWrite
                | CanonicalTool::TaskCreate
                | CanonicalTool::TaskUpdate
                | CanonicalTool::TaskGet
                | CanonicalTool::TaskList
                | CanonicalTool::TaskStop
                | CanonicalTool::TaskOutput,
            ) => ToolColorClass::Edit,
            Some(
                CanonicalTool::Bash
                | CanonicalTool::PowerShell
                | CanonicalTool::Monitor
                | CanonicalTool::Lsp
                | CanonicalTool::EnterPlanMode
                | CanonicalTool::ExitPlanMode
                | CanonicalTool::EnterWorktree
                | CanonicalTool::ExitWorktree,
            ) => ToolColorClass::Command,
            Some(
                CanonicalTool::Read
                | CanonicalTool::Glob
                | CanonicalTool::Grep
                | CanonicalTool::ToolSearch,
            ) => ToolColorClass::Read,
            Some(
                CanonicalTool::Agent
                | CanonicalTool::Skill
                | CanonicalTool::SendMessage
                | CanonicalTool::TeamCreate
                | CanonicalTool::TeamDelete,
            ) => ToolColorClass::Agent,
            Some(
                CanonicalTool::WebFetch
                | CanonicalTool::WebSearch
                | CanonicalTool::CronCreate
                | CanonicalTool::CronDelete
                | CanonicalTool::CronList
                | CanonicalTool::RemoteTrigger,
            ) => ToolColorClass::Network,
            Some(CanonicalTool::AskUserQuestion | CanonicalTool::PushNotification) => {
                ToolColorClass::Interaction
            }
            None => ToolColorClass::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolColorClass {
    Edit,
    Command,
    Read,
    Agent,
    Network,
    Interaction,
    Unknown,
}

pub fn log_file_path(pane_id: &str) -> PathBuf {
    LogPaths::current().path(pane_id)
}

/// Resolve the server socket once for all panes in a refresh.
pub(crate) struct LogPaths {
    dir: PathBuf,
    server: String,
}

impl LogPaths {
    pub(crate) fn current() -> Self {
        let dir = std::env::var_os(ACTIVITY_DIR_ENV).unwrap_or_else(|| OsString::from("/tmp"));
        Self::new(PathBuf::from(dir), std::env::var("TMUX").ok().as_deref())
    }

    fn new(dir: PathBuf, tmux: Option<&str>) -> Self {
        Self {
            dir,
            server: crate::pane_lock::server_id(tmux),
        }
    }

    pub(crate) fn path(&self, pane_id: &str) -> PathBuf {
        let encoded = pane_id.replace('%', "_");
        self.dir
            .join(format!("tmux-agent-activity-{}{encoded}.log", self.server))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogVersion {
    // Rotation and same-size rewrites can preserve mtime.
    inode: u64,
    changed: (i64, i64),
    modified: std::time::SystemTime,
    len: u64,
}

/// A cheap cache key for activity logs. File length detects appends that share
/// a timestamp with the previous write on filesystems with coarser clocks.
pub fn log_version(pane_id: &str) -> Option<LogVersion> {
    version_at(&log_file_path(pane_id))
}

fn version_at(path: &Path) -> Option<LogVersion> {
    let metadata = fs::metadata(path).ok()?;
    Some(LogVersion {
        inode: metadata.ino(),
        changed: (metadata.ctime(), metadata.ctime_nsec()),
        modified: metadata.modified().ok()?,
        len: metadata.len(),
    })
}

/// One pane's log for a single refresh. The task list and the focused
/// activity tab can both need the contents, or both hit their own caches.
pub(crate) struct ActivityLog {
    path: PathBuf,
    pub(crate) version: Option<LogVersion>,
    content: Option<String>,
}

impl ActivityLog {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self {
            version: version_at(&path),
            path,
            content: None,
        }
    }

    fn content(&mut self) -> &str {
        self.content.get_or_insert_with(|| {
            fs::read_to_string(&self.path).unwrap_or_else(|_| {
                // A failed read clears both views and must be retried next tick.
                self.version = None;
                String::new()
            })
        })
    }

    pub(crate) fn entries(&mut self, max_entries: usize) -> Vec<ActivityEntry> {
        parse_entries(self.content(), max_entries)
    }

    pub(crate) fn task_progress(&mut self) -> TaskProgress {
        // TaskCreate can be far outside the display window.
        reduce_tasks(
            self.content()
                .split('\n')
                .filter_map(parse_entry)
                .map(|(_, tool, label)| (tool, label)),
        )
    }
}

fn parse_entry(line: &str) -> Option<(&str, &str, &str)> {
    let mut parts = line.splitn(3, '|');
    Some((parts.next()?, parts.next()?, parts.next().unwrap_or("")))
}

pub fn read_activity_log(pane_id: &str, max_entries: usize) -> Vec<ActivityEntry> {
    let content = fs::read_to_string(log_file_path(pane_id)).unwrap_or_default();
    parse_entries(&content, max_entries)
}

fn parse_entries(content: &str, max_entries: usize) -> Vec<ActivityEntry> {
    // The limit counts non-empty lines, including malformed lines and reset markers.
    let limit = if max_entries == 0 {
        usize::MAX
    } else {
        max_entries
    };
    content
        .rsplit('\n')
        .filter(|line| !line.is_empty())
        .take(limit)
        .filter_map(parse_entry)
        .map(|(timestamp, tool, label)| ActivityEntry {
            timestamp: timestamp.to_owned(),
            tool: tool.to_owned(),
            label: label.to_owned(),
        })
        .collect()
}

/// Per-task status extracted from the activity log.
#[derive(Debug, Clone, PartialEq)]
pub enum TaskStatus {
    Pending,
    InProgress,
    Completed,
}

/// Summary of task progress for a single pane.
#[derive(Debug, Clone, Default)]
pub struct TaskProgress {
    pub tasks: Vec<(String, TaskStatus)>, // (subject, status)
}

impl TaskProgress {
    pub fn completed_count(&self) -> usize {
        self.tasks
            .iter()
            .filter(|(_, s)| *s == TaskStatus::Completed)
            .count()
    }

    pub fn in_progress_count(&self) -> usize {
        self.tasks
            .iter()
            .filter(|(_, s)| *s == TaskStatus::InProgress)
            .count()
    }

    pub fn total(&self) -> usize {
        self.tasks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    pub fn all_completed(&self) -> bool {
        !self.tasks.is_empty() && self.tasks.iter().all(|(_, s)| *s == TaskStatus::Completed)
    }
}

/// Sentinel tool name written to the activity log at assistant-turn boundaries.
/// Acts as a hard reset barrier for task progress parsing so state from a
/// previous run cannot leak into a new one.
pub const TASK_RESET_MARKER: &str = "__task_reset__";

/// Parse task progress from activity log entries.
/// Entries are in reverse chronological order (newest first), so we reverse to process in order.
pub fn parse_task_progress(entries: &[ActivityEntry]) -> TaskProgress {
    reduce_tasks(
        entries
            .iter()
            .rev()
            .map(|entry| (entry.tool.as_str(), entry.label.as_str())),
    )
}

/// Consume chronological events, owning only the subjects that survive.
fn reduce_tasks<'a>(events: impl Iterator<Item = (&'a str, &'a str)>) -> TaskProgress {
    let mut tasks: Vec<(&str, &str, TaskStatus)> = Vec::new(); // (id, subject, status)
    for (tool, label) in events {
        match tool {
            TASK_RESET_MARKER => {
                tasks.clear();
            }
            "TaskCreate" => {
                // Label format: "#1 subject" or just "subject"
                let (id, subject) = if let Some(rest) = label.strip_prefix('#') {
                    rest.split_once(' ').unwrap_or((rest, ""))
                } else {
                    ("", label)
                };
                // Reset when a new task set starts:
                // - ID already exists (restarted session reusing IDs), or
                // - all existing tasks are completed (new batch)
                let all_done =
                    !tasks.is_empty() && tasks.iter().all(|(_, _, s)| *s == TaskStatus::Completed);
                let id_exists =
                    !id.is_empty() && tasks.iter().any(|(existing_id, _, _)| *existing_id == id);
                if id_exists || all_done {
                    tasks.clear();
                }
                tasks.push((id, subject, TaskStatus::Pending));
            }
            "TaskUpdate" => {
                // Label format: "completed #1" or "in_progress #2"
                if let Some((status_str, target)) = label.split_once(' ') {
                    let id = target.trim_start_matches('#');
                    let new_status = match status_str {
                        "completed" => TaskStatus::Completed,
                        "in_progress" => TaskStatus::InProgress,
                        "deleted" => {
                            // Remove deleted tasks
                            tasks.retain(|(tid, _, _)| *tid != id);
                            continue;
                        }
                        _ => TaskStatus::Pending,
                    };
                    // Find and update matching task
                    if let Some(task) = tasks.iter_mut().find(|(tid, _, _)| *tid == id) {
                        task.2 = new_status;
                    }
                }
            }
            _ => {}
        }
    }

    TaskProgress {
        tasks: tasks
            .into_iter()
            .map(|(_, subject, status)| (subject.to_owned(), status))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn test_parse_activity_log() {
        let pane_id = "%99_test";
        let path = log_file_path(pane_id);
        let mut f = fs::File::create(&path).unwrap();
        writeln!(f, "10:30|Read|package.json").unwrap();
        writeln!(f, "10:31|Edit|sidebar.sh").unwrap();
        writeln!(f, "10:32|Bash|cargo build").unwrap();
        drop(f);

        let entries = read_activity_log(pane_id, 50);

        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].tool, "Bash");
        assert_eq!(entries[0].label, "cargo build");
        assert_eq!(entries[2].tool, "Read");

        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn task_and_display_views_share_one_read_in_a_refresh() {
        let file = tempfile::NamedTempFile::new().unwrap();
        fs::write(
            file.path(),
            "10:00|TaskCreate|#1 stale\n10:01|__task_reset__\n\
             10:02|TaskCreate|#2 build | test\n10:03|TaskCreate|no id\n\
             10:04|TaskUpdate|in_progress ##2\nmalformed\n10:05|Read",
        )
        .unwrap();
        let mut log = ActivityLog::new(file.path().to_owned());
        let progress = log.task_progress();
        file.close().unwrap();

        let entries = log.entries(0);
        assert_eq!(entries.len(), 6);
        assert_eq!(entries[0].label, "");
        assert_eq!(entries[4].tool, TASK_RESET_MARKER);
        assert_eq!(parse_task_progress(&entries).tasks, progress.tasks);
        assert_eq!(
            progress.tasks,
            [
                ("build | test".into(), TaskStatus::InProgress),
                ("no id".into(), TaskStatus::Pending),
            ]
        );
    }

    #[test]
    fn test_is_command_tool() {
        // Only the tools whose label is a shell command line paint command
        // syntax; the check now runs through the parsed vocabulary.
        for tool in ["Bash", "PowerShell", "Monitor"] {
            assert!(tool_entry(tool).is_command_tool(), "{tool}");
        }
        for tool in [
            "Read",
            "Patch",
            "TodoWrite",
            "mcp__context7__query-docs",
            "unknown",
        ] {
            assert!(!tool_entry(tool).is_command_tool(), "{tool}");
        }
    }

    fn tool_entry(tool: &str) -> ActivityEntry {
        ActivityEntry {
            timestamp: "10:00".into(),
            tool: tool.into(),
            label: String::new(),
        }
    }

    #[test]
    fn test_tool_color() {
        let entry = ActivityEntry {
            timestamp: "10:00".into(),
            tool: "Edit".into(),
            label: "test".into(),
        };
        assert_eq!(entry.tool_color_class(), ToolColorClass::Edit);

        let entry = ActivityEntry {
            timestamp: "10:00".into(),
            tool: "Bash".into(),
            label: "test".into(),
        };
        assert_eq!(entry.tool_color_class(), ToolColorClass::Command);

        let entry = ActivityEntry {
            timestamp: "10:00".into(),
            tool: "WebFetch".into(),
            label: "example.com".into(),
        };
        assert_eq!(entry.tool_color_class(), ToolColorClass::Network);

        let entry = ActivityEntry {
            timestamp: "10:00".into(),
            tool: "WebSearch".into(),
            label: "rust tutorial".into(),
        };
        assert_eq!(entry.tool_color_class(), ToolColorClass::Network);

        let entry = ActivityEntry {
            timestamp: "10:00".into(),
            tool: "ToolSearch".into(),
            label: "".into(),
        };
        assert_eq!(entry.tool_color_class(), ToolColorClass::Read);

        let entry = ActivityEntry {
            timestamp: "10:00".into(),
            tool: "PowerShell".into(),
            label: "Get-Process".into(),
        };
        assert_eq!(entry.tool_color_class(), ToolColorClass::Command);

        let entry = ActivityEntry {
            timestamp: "10:00".into(),
            tool: "Monitor".into(),
            label: "tail -f server.log".into(),
        };
        assert_eq!(entry.tool_color_class(), ToolColorClass::Command);

        let entry = ActivityEntry {
            timestamp: "10:00".into(),
            tool: "PushNotification".into(),
            label: "Deploy complete".into(),
        };
        assert_eq!(entry.tool_color_class(), ToolColorClass::Interaction);

        // Tool-mutating names added with the agent adapters share the edit
        // color: a patch document and a todo list both change project files.
        let entry = ActivityEntry {
            timestamp: "10:00".into(),
            tool: "Patch".into(),
            label: "activity.rs".into(),
        };
        assert_eq!(entry.tool_color_class(), ToolColorClass::Edit);

        let entry = ActivityEntry {
            timestamp: "10:00".into(),
            tool: "TodoWrite".into(),
            label: "2 tasks · Adding a test".into(),
        };
        assert_eq!(entry.tool_color_class(), ToolColorClass::Edit);

        let entry = ActivityEntry {
            timestamp: "10:00".into(),
            tool: "UnknownTool".into(),
            label: "".into(),
        };
        assert_eq!(entry.tool_color_class(), ToolColorClass::Unknown);

        // Names the vocabulary knows but the classifier used to match as bare
        // literals keep their classes; a name it does not know stays gray.
        for (tool, want) in [
            ("TaskList", ToolColorClass::Edit),
            ("CronList", ToolColorClass::Network),
            ("RemoteTrigger", ToolColorClass::Network),
            ("TeamDelete", ToolColorClass::Agent),
            ("LSP", ToolColorClass::Command),
            ("NotebookEdit", ToolColorClass::Edit),
            ("CronCreate", ToolColorClass::Network),
            ("AskUserQuestion", ToolColorClass::Interaction),
        ] {
            assert_eq!(tool_entry(tool).tool_color_class(), want, "{tool}");
        }

        // Any `mcp__<server>__<tool>` name gets the MCP category color
        // instead of falling through to the gray default.
        let entry = ActivityEntry {
            timestamp: "10:00".into(),
            tool: "mcp__context7__query-docs".into(),
            label: "".into(),
        };
        assert_eq!(entry.tool_color_class(), ToolColorClass::Network);

        let entry = ActivityEntry {
            timestamp: "10:00".into(),
            tool: "mcp__chrome-devtools__navigate_page".into(),
            label: "".into(),
        };
        assert_eq!(entry.tool_color_class(), ToolColorClass::Network);
    }

    #[test]
    fn server_logs_are_separate_and_client_suffix_independent() {
        let path = |tmux| LogPaths::new(PathBuf::from("/tmp"), Some(tmux)).path("%0");
        assert_eq!(path("/tmp/a,1,0"), path("/tmp/a,2,4"));
        assert_ne!(path("/tmp/a,1,0"), path("/tmp/b,1,0"));
    }

    #[test]
    fn test_log_file_path() {
        let path = log_file_path("%5");
        let expected_dir = std::env::var_os(ACTIVITY_DIR_ENV).unwrap_or_else(|| "/tmp".into());
        let server = crate::pane_lock::server_id(std::env::var("TMUX").ok().as_deref());
        assert_eq!(
            path,
            PathBuf::from(expected_dir).join(format!("tmux-agent-activity-{server}_5.log"))
        );
    }

    #[test]
    fn test_read_activity_log_max_entries() {
        let pane_id = "%TEST_MAX";
        let path = log_file_path(pane_id);
        let mut f = fs::File::create(&path).unwrap();
        for i in 0..10 {
            writeln!(f, "10:{:02}|Read|file{i}.rs", i).unwrap();
        }
        drop(f);

        let entries = read_activity_log(pane_id, 3);
        assert_eq!(entries.len(), 3);
        // Should be last 3, reversed (newest first)
        assert_eq!(entries[0].label, "file9.rs");
        assert_eq!(entries[1].label, "file8.rs");
        assert_eq!(entries[2].label, "file7.rs");

        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn test_parse_web_tools() {
        let pane_id = "%99_web_test";
        let path = log_file_path(pane_id);
        let mut f = fs::File::create(&path).unwrap();
        writeln!(f, "11:00|WebFetch|example.com").unwrap();
        writeln!(f, "11:01|WebSearch|rust tutorial").unwrap();
        writeln!(f, "11:02|ToolSearch|").unwrap();
        drop(f);

        let entries = read_activity_log(pane_id, 50);
        assert_eq!(entries.len(), 3);
        // Reversed (newest first)
        assert_eq!(entries[0].tool, "ToolSearch");
        assert_eq!(entries[0].label, "");
        assert_eq!(entries[1].tool, "WebSearch");
        assert_eq!(entries[1].label, "rust tutorial");
        assert_eq!(entries[2].tool, "WebFetch");
        assert_eq!(entries[2].label, "example.com");

        fs::remove_file(&path).unwrap();
    }

    fn task_entry(tool: &str, label: &str) -> ActivityEntry {
        ActivityEntry {
            timestamp: "10:00".into(),
            tool: tool.into(),
            label: label.into(),
        }
    }

    #[test]
    fn test_parse_task_progress_basic() {
        let entries = vec![
            task_entry("TaskUpdate", "completed #1"),
            task_entry("TaskUpdate", "in_progress #2"),
            task_entry("TaskUpdate", "in_progress #1"),
            task_entry("TaskCreate", "#2 Wire RepoGroup"),
            task_entry("TaskCreate", "#1 Add RepoGroup"),
        ];
        let progress = parse_task_progress(&entries);
        assert_eq!(progress.total(), 2);
        assert_eq!(progress.completed_count(), 1);
        assert_eq!(progress.in_progress_count(), 1);
        assert_eq!(progress.tasks[0].0, "Add RepoGroup");
        assert_eq!(progress.tasks[0].1, TaskStatus::Completed);
        assert_eq!(progress.tasks[1].0, "Wire RepoGroup");
        assert_eq!(progress.tasks[1].1, TaskStatus::InProgress);
    }

    /// The task band is derived from activity labels, so the label extractor in
    /// `cli::label` and this parser are one contract in two files. This test
    /// feeds the parser the extractor's real output instead of hand-written
    /// labels, so a format change on either side fails here.
    #[test]
    fn test_task_progress_parses_extractor_labels() {
        use crate::cli::label::extract_tool_label;
        use serde_json::json;

        let create = extract_tool_label(
            "TaskCreate",
            &json!({"subject": "Wire the adapter"}),
            &json!({"task": {"id": "1"}}),
        );
        assert_eq!(create, "#1 Wire the adapter");
        let update = extract_tool_label(
            "TaskUpdate",
            &json!({"status": "completed", "taskId": "1"}),
            &json!({}),
        );
        assert_eq!(update, "completed #1");

        // Newest first, the order the activity log is read in.
        let entries = vec![
            task_entry("TaskUpdate", &update),
            task_entry("TaskCreate", &create),
        ];
        let progress = parse_task_progress(&entries);
        assert_eq!(progress.total(), 1);
        assert_eq!(progress.completed_count(), 1);
        assert!(progress.all_completed());
        // The subject is what the band prints, so the format has to survive
        // the round trip, not just the id.
        assert_eq!(progress.tasks[0].0, "Wire the adapter");

        // `deleted` removes the task again — the third parser branch that
        // reads an extractor-written label.
        let deleted = extract_tool_label(
            "TaskUpdate",
            &json!({"status": "deleted", "taskId": "1"}),
            &json!({}),
        );
        assert_eq!(deleted, "deleted #1");
        let entries = vec![
            task_entry("TaskUpdate", &deleted),
            task_entry("TaskUpdate", &update),
            task_entry("TaskCreate", &create),
        ];
        assert_eq!(parse_task_progress(&entries).total(), 0);
    }

    #[test]
    fn test_parse_task_progress_empty() {
        let entries = vec![
            task_entry("Read", "file.rs"),
            task_entry("Bash", "cargo build"),
        ];
        let progress = parse_task_progress(&entries);
        assert!(progress.is_empty());
    }

    #[test]
    fn test_parse_task_progress_deleted() {
        let entries = vec![
            task_entry("TaskUpdate", "deleted #3"),
            task_entry("TaskUpdate", "in_progress #3"),
            task_entry("TaskUpdate", "in_progress #2"),
            task_entry("TaskUpdate", "completed #1"),
            task_entry("TaskCreate", "#3 Temp task"),
            task_entry("TaskCreate", "#2 Real task B"),
            task_entry("TaskCreate", "#1 Real task A"),
        ];
        let progress = parse_task_progress(&entries);
        // #1 completed, #2 in_progress, #3 deleted → 2 tasks remain (not all completed)
        assert_eq!(progress.total(), 2);
        assert_eq!(progress.tasks[0].0, "Real task A");
        assert_eq!(progress.tasks[1].0, "Real task B");
    }

    #[test]
    fn test_parse_task_progress_resets_when_all_completed() {
        // First batch: 2 tasks, both completed. Then new batch starts.
        let entries = vec![
            task_entry("TaskUpdate", "in_progress #3"),
            task_entry("TaskCreate", "#3 New batch task"),
            task_entry("TaskUpdate", "completed #2"),
            task_entry("TaskUpdate", "completed #1"),
            task_entry("TaskUpdate", "in_progress #2"),
            task_entry("TaskUpdate", "in_progress #1"),
            task_entry("TaskCreate", "#2 Old task B"),
            task_entry("TaskCreate", "#1 Old task A"),
        ];
        let progress = parse_task_progress(&entries);
        assert_eq!(progress.total(), 1);
        assert_eq!(progress.tasks[0].0, "New batch task");
        assert_eq!(progress.tasks[0].1, TaskStatus::InProgress);
    }

    #[test]
    fn test_parse_task_progress_no_reset_while_in_progress() {
        // First batch still has in_progress task, new task added
        let entries = vec![
            task_entry("TaskCreate", "#3 Extra task"),
            task_entry("TaskUpdate", "completed #1"),
            task_entry("TaskUpdate", "in_progress #2"),
            task_entry("TaskUpdate", "in_progress #1"),
            task_entry("TaskCreate", "#2 Task B"),
            task_entry("TaskCreate", "#1 Task A"),
        ];
        let progress = parse_task_progress(&entries);
        // Should keep all 3 since task #2 is still in_progress
        assert_eq!(progress.total(), 3);
    }

    #[test]
    fn test_parse_task_progress_resets_on_marker() {
        // Previous run left #1 completed and #2 in_progress.
        // A task-reset marker is written at turn boundary, then new run creates #3.
        // The marker must drop everything before it.
        let entries = vec![
            task_entry("TaskUpdate", "in_progress #3"),
            task_entry("TaskCreate", "#3 Fresh task"),
            task_entry(TASK_RESET_MARKER, ""),
            task_entry("TaskUpdate", "in_progress #2"),
            task_entry("TaskUpdate", "completed #1"),
            task_entry("TaskUpdate", "in_progress #1"),
            task_entry("TaskCreate", "#2 Stale task B"),
            task_entry("TaskCreate", "#1 Stale task A"),
        ];
        let progress = parse_task_progress(&entries);
        assert_eq!(progress.total(), 1);
        assert_eq!(progress.tasks[0].0, "Fresh task");
        assert_eq!(progress.tasks[0].1, TaskStatus::InProgress);
    }

    #[test]
    fn test_parse_task_progress_resets_on_new_session() {
        // Simulates: old session had 3 tasks, new session starts with TaskCreate #1
        let entries = vec![
            task_entry("TaskUpdate", "in_progress #1"),
            task_entry("TaskCreate", "#1 New task"),
            task_entry("Read", "file.rs"),
            task_entry("TaskUpdate", "completed #3"),
            task_entry("TaskUpdate", "completed #2"),
            task_entry("TaskUpdate", "completed #1"),
            task_entry("TaskCreate", "#3 Old task C"),
            task_entry("TaskCreate", "#2 Old task B"),
            task_entry("TaskCreate", "#1 Old task A"),
        ];
        let progress = parse_task_progress(&entries);
        // Should only have the new session's task
        assert_eq!(progress.total(), 1);
        assert_eq!(progress.tasks[0].0, "New task");
        assert_eq!(progress.tasks[0].1, TaskStatus::InProgress);
    }
}
