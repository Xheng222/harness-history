//! What a tool call was about, from its name and input.

use hh_core::Delta;
use hh_core::Hunk;
use hh_core::ToolCall;
use hh_core::ToolKind;
use hh_core::text::one_line;
use serde::Deserialize;
use serde_json::Map;
use serde_json::Value;

const TITLE: usize = 200;

/// Input fields that describe a call, best first.
const SALIENT: [&str; 14] = [
    "title",
    "description",
    "summary",
    "query",
    "question",
    "url",
    "path",
    "file_path",
    "name",
    "command",
    "task",
    "message",
    "prompt",
    "reason",
];

pub type Input = Map<String, Value>;

pub fn field<'a>(input: &'a Input, name: &str) -> Option<&'a str> {
    input
        .get(name)?
        .as_str()
        .filter(|text| !text.trim().is_empty())
}

pub fn call(id: &str, name: &str, input: &Input) -> ToolCall {
    let line = |name| field(input, name).map(|text| one_line(text, TITLE));
    let kind = kind(name);
    let (title, subtitle) = match name {
        "Bash" | "PowerShell" | "Monitor" => match (line("description"), line("command")) {
            (Some(description), command) => (Some(description), command),
            (None, command) => (command, None),
        },
        "Read" | "NotebookRead" => (
            line("file_path").or_else(|| line("notebook_path")),
            range(input),
        ),
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => {
            (line("file_path").or_else(|| line("notebook_path")), None)
        }
        "Grep" | "Glob" => (line("pattern"), line("path").or_else(|| line("glob"))),
        "LS" => (line("path"), None),
        "WebFetch" => (line("url"), line("prompt")),
        "WebSearch" | "ToolSearch" => (line("query"), None),
        "Agent" | "Task" => (line("description"), line("subagent_type")),
        "SendMessage" => {
            let text = line("summary")
                .or_else(|| line("message"))
                .or_else(|| line("content"));
            (text, line("to").or_else(|| line("recipient")))
        }
        "TaskStop" | "TaskOutput" | "KillShell" | "BashOutput" => (
            line("task_id")
                .or_else(|| line("shell_id"))
                .or_else(|| line("bash_id")),
            None,
        ),
        "TodoWrite" => (current_todo(input), None),
        "TaskCreate" => (line("subject"), None),
        "ExitPlanMode" => (line("plan"), None),
        "AskUserQuestion" => (first_question(input), None),
        "Skill" => (line("skill").or_else(|| line("command")), line("args")),
        _ => (SALIENT.iter().find_map(|name| line(name)), None),
    };
    ToolCall {
        call_id: id.to_owned(),
        name: name.to_owned(),
        kind,
        title: title.unwrap_or_default(),
        subtitle,
        delta: planned_delta(name, input),
        ..ToolCall::default()
    }
}

fn kind(name: &str) -> ToolKind {
    match name {
        "Bash" | "PowerShell" | "BashOutput" | "KillShell" | "Monitor" | "TaskStop"
        | "TaskOutput" => ToolKind::Shell,
        "Read" | "NotebookRead" => ToolKind::Read,
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => ToolKind::Edit,
        "Grep" | "Glob" | "LS" | "LSP" => ToolKind::Search,
        "WebFetch" | "WebSearch" => ToolKind::Web,
        "Agent" | "Task" | "SendMessage" | "Workflow" | "ListAgents" => ToolKind::Agent,
        "TodoWrite" | "TaskCreate" | "TaskUpdate" | "TaskList" | "TaskGet" | "EnterPlanMode"
        | "ExitPlanMode" => ToolKind::Plan,
        "AskUserQuestion" => ToolKind::Question,
        "Skill" => ToolKind::Skill,
        name if name.starts_with("mcp__") => ToolKind::Mcp,
        _ => ToolKind::Other,
    }
}

fn range(input: &Input) -> Option<String> {
    let offset = input.get("offset").and_then(Value::as_u64);
    let limit = input.get("limit").and_then(Value::as_u64);
    match (offset, limit) {
        (Some(offset), Some(limit)) => Some(format!("{offset}–{}", offset + limit)),
        (Some(offset), None) => Some(format!("{offset}–")),
        (None, Some(limit)) => Some(format!("1–{limit}")),
        (None, None) => field(input, "pages").map(|pages| format!("p. {pages}")),
    }
}

fn current_todo(input: &Input) -> Option<String> {
    let todos = input.get("todos")?.as_array()?;
    let active = todos
        .iter()
        .find(|todo| todo["status"] == "in_progress")
        .or(todos.last())?;
    Some(one_line(active["content"].as_str()?, TITLE))
}

fn first_question(input: &Input) -> Option<String> {
    Some(one_line(
        input.get("questions")?.get(0)?["question"].as_str()?,
        TITLE,
    ))
}

/// Lines a file tool intends to change, for a call that succeeds without a
/// recorded patch.
fn planned_delta(name: &str, input: &Input) -> Option<Delta> {
    let lines = |name| field(input, name).map_or(0, |text| text.lines().count() as u32);
    match name {
        "Write" => Some(Delta {
            added: lines("content"),
            removed: 0,
        }),
        "Edit" => Some(Delta {
            added: lines("new_string"),
            removed: lines("old_string"),
        }),
        _ => None,
    }
}

/// The part of `toolUseResult` that a transcript needs.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ToolOutcome {
    pub structured_patch: Option<Vec<Patch>>,
    pub bash_edit_diff: Option<BashEdits>,
    agent_id: Option<String>,
    resumed_agent_id: Option<String>,
    pin: Option<Addressee>,
}

/// The agent that a message was queued for.
#[derive(Deserialize)]
struct Addressee {
    id: String,
}

/// Files changed by a shell command.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BashEdits {
    pub files: Vec<BashEdit>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BashEdit {
    pub file_path: String,
    pub hunks: Vec<Patch>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Patch {
    old_start: u32,
    new_start: u32,
    lines: Vec<String>,
}

impl From<Patch> for Hunk {
    fn from(patch: Patch) -> Self {
        Self {
            old_start: patch.old_start,
            new_start: patch.new_start,
            lines: patch.lines,
        }
    }
}

impl ToolOutcome {
    /// Agent that the call started or addressed.
    pub fn agent(&self) -> Option<String> {
        let addressed = self.pin.as_ref().map(|pin| &pin.id);
        self.agent_id
            .as_ref()
            .or(self.resumed_agent_id.as_ref())
            .or(addressed)
            .cloned()
    }

    pub fn delta(&self) -> Option<Delta> {
        let own = self.structured_patch.as_deref().unwrap_or_default();
        let shell = self.bash_edit_diff.iter().flat_map(|edits| &edits.files);
        let mut lines = own
            .iter()
            .chain(shell.flat_map(|file| &file.hunks))
            .flat_map(|patch| &patch.lines)
            .peekable();
        lines.peek()?;
        let mut delta = Delta::default();
        for line in lines {
            delta.added += u32::from(line.starts_with('+'));
            delta.removed += u32::from(line.starts_with('-'));
        }
        Some(delta)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn describe(name: &str, input: Value) -> ToolCall {
        call("t1", name, input.as_object().unwrap())
    }

    #[test]
    fn prefers_the_description_of_a_command() {
        let with = describe(
            "Bash",
            serde_json::json!({"command": "ls\n-la", "description": "List"}),
        );
        assert_eq!(
            (with.title.as_str(), with.subtitle.as_deref()),
            ("List", Some("ls -la"))
        );
        let without = describe("Bash", serde_json::json!({"command": "ls"}));
        assert_eq!((without.title.as_str(), without.subtitle), ("ls", None));
    }

    #[test]
    fn describes_unknown_tools_by_a_salient_field() {
        let call = describe(
            "mcp__jira__create",
            serde_json::json!({"task": "Fix login", "n": 1}),
        );
        assert_eq!(
            (call.kind, call.title.as_str()),
            (ToolKind::Mcp, "Fix login")
        );
        assert_eq!(describe("Future", serde_json::json!({"n": 1})).title, "");
    }

    #[test]
    fn counts_recorded_patches() {
        let outcome: ToolOutcome = serde_json::from_value(serde_json::json!({
            "structuredPatch": [{"oldStart": 1, "newStart": 1, "lines": [" a", "-b", "+c", "+d"]}],
        }))
        .unwrap();
        assert_eq!(
            outcome.delta(),
            Some(Delta {
                added: 2,
                removed: 1
            })
        );
    }
}
