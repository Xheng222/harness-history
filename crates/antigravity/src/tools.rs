//! Translates Antigravity tool calls into the shared model.

use hh_core::Change;
use hh_core::Delta;
use hh_core::FileDiff;
use hh_core::ToolCall;
use hh_core::ToolKind;
use hh_core::text::one_line;
use serde_json::Map;
use serde_json::Value;

const TITLE: usize = 200;

/// Salient fields checked in priority order for unknown or MCP tools.
const SALIENT: [&str; 16] = [
    "toolSummary",
    "title",
    "description",
    "summary",
    "query",
    "Query",
    "question",
    "url",
    "Url",
    "Path",
    "path",
    "file_path",
    "CommandLine",
    "command",
    "Prompt",
    "Message",
];

pub type Input = Map<String, Value>;

/// Decode tool arguments. When `stringified` is true (compact
/// `transcript.jsonl`), every argument value is JSON-encoded inside a string.
pub fn decode_args(raw: Option<&Value>, stringified: bool) -> Input {
    let Some(Value::Object(map)) = raw else {
        return Input::new();
    };
    if !stringified {
        return map.clone();
    }
    let all_strings = !map.is_empty() && map.values().all(Value::is_string);
    if !all_strings {
        return map.clone();
    }
    let parsed: Option<Input> = map
        .iter()
        .map(|(k, v)| {
            let text = v.as_str()?;
            let value = serde_json::from_str::<Value>(text).ok()?;
            Some((k.clone(), value))
        })
        .collect();
    parsed.unwrap_or_else(|| map.clone())
}

pub fn field<'a>(input: &'a Input, names: &[&str]) -> Option<&'a str> {
    names.iter().find_map(|name| {
        input
            .get(*name)?
            .as_str()
            .filter(|text| !text.trim().is_empty())
    })
}

pub fn raw_field<'a>(input: &'a Input, names: &[&str]) -> Option<&'a str> {
    names.iter().find_map(|name| input.get(*name)?.as_str())
}

pub fn call(call_id: &str, raw_name: &str, input: &Input) -> ToolCall {
    let line = |names: &[&str]| field(input, names).map(|text| one_line(text, TITLE));
    let (name, kind) = normalize_name_and_kind(raw_name, input);
    let lower = raw_name.to_ascii_lowercase();
    let (title, subtitle) = match lower.as_str() {
        "run_command" | "bash" | "shell" => {
            let cmd = line(&[
                "CommandLine",
                "command_line",
                "commandLine",
                "command",
                "cmd",
            ]);
            let summary = line(&["toolSummary", "description", "summary"]);
            match (summary, cmd) {
                (Some(summary), command) => (Some(summary), command),
                (None, command) => (command, None),
            }
        }
        "manage_task" => {
            let action = line(&["Action", "action"]);
            let task = line(&["TaskId", "task_id"])
                .map(|id| id.rsplit('/').next().unwrap_or(&id).to_owned());
            (action, task)
        }
        "read_file" | "view_file" | "view_file_outline" | "view_code_item" => (
            line(&[
                "Path",
                "AbsolutePath",
                "File",
                "path",
                "file_path",
                "filePath",
            ]),
            line_range(input),
        ),
        "edit_file"
        | "write_file"
        | "write_to_file"
        | "replace_file_content"
        | "multi_replace_file_content" => (
            line(&[
                "Path",
                "TargetFile",
                "AbsolutePath",
                "path",
                "file_path",
                "filePath",
            ]),
            None,
        ),
        "grep_search" | "ripgrep" | "find_by_name" | "glob" => (
            line(&["Query", "Pattern", "query", "pattern"]),
            line(&[
                "SearchPath",
                "SearchDirectory",
                "DirectoryPath",
                "Path",
                "path",
            ]),
        ),
        "list_dir" => (line(&["DirectoryPath", "Path", "path"]), None),
        "search_web" | "web_search" => (
            line(&["query", "Query", "search_query", "q"]),
            line(&["domain"]),
        ),
        "read_url_content" | "fetch_url" => (line(&["Url", "url", "URL"]), None),
        "invoke_subagent" => {
            let role = line(&["Role", "role"]);
            let prompt = line(&["Prompt", "prompt"]);
            let sub = role.or_else(|| line(&["TypeName", "type_name"]));
            (
                sub.or_else(|| prompt.clone()),
                line(&["TypeName"]).filter(|t| Some(t.as_str()) != field(input, &["Role"])),
            )
        }
        "send_message" => (
            line(&["Message", "message", "content"]),
            line(&["Recipient", "recipient"]),
        ),
        "swarm" => {
            let action = line(&["action", "Action"]);
            let name = line(&["name", "Name"]);
            let brief = line(&["brief", "Brief"]);
            let title = match (action.as_deref(), name.as_deref()) {
                (Some(a), Some(n)) => Some(format!("{a} @{n}")),
                (Some(a), None) => Some(a.to_owned()),
                (None, Some(n)) => Some(format!("@{n}")),
                (None, None) => brief.clone(),
            };
            let subtitle = brief.filter(|b| Some(b) != title.as_ref());
            (title, subtitle)
        }
        "update_steps" => (current_step(input), None),
        "ask_question" => (first_question(input), None),
        "call_mcp_tool" => {
            let args = input
                .get("Arguments")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let salient = SALIENT
                .iter()
                .find_map(|key| field(&args, &[key]).map(|v| one_line(v, TITLE)))
                .or_else(|| line(&["toolSummary"]));
            (salient, None)
        }
        "schedule" => (line(&["Prompt", "prompt"]), line(&["CronExpression"])),
        _ => (
            SALIENT
                .iter()
                .find_map(|key| field(input, &[key]).map(|v| one_line(v, TITLE))),
            None,
        ),
    };
    ToolCall {
        call_id: call_id.to_owned(),
        name,
        kind,
        title: title.unwrap_or_default(),
        subtitle,
        delta: planned_delta(&lower, input),
        child: initial_child(&lower, input),
        ..ToolCall::default()
    }
}

/// Map Antigravity tool names into `(display_name, ToolKind)`. MCP tools are
/// normalized to `mcp__<server>__<tool>` so the UI shows server tooltips
/// consistently with Claude Code and Codex.
fn normalize_name_and_kind(raw: &str, input: &Input) -> (String, ToolKind) {
    let lower = raw.to_ascii_lowercase();
    if lower == "call_mcp_tool" {
        let server = field(input, &["ServerName", "server_name"]).unwrap_or("mcp");
        let tool = field(input, &["ToolName", "tool_name"]).unwrap_or("call");
        return (format!("mcp__{server}__{tool}"), ToolKind::Mcp);
    }
    if let Some(rest) = raw.strip_prefix("mcp__") {
        return (format!("mcp__{rest}"), ToolKind::Mcp);
    }
    if let Some(rest) = raw.strip_prefix("mcp_")
        && let Some((server, tool)) = rest.split_once('_')
        && !server.is_empty()
        && !tool.is_empty()
    {
        return (format!("mcp__{server}__{tool}"), ToolKind::Mcp);
    }
    let kind = match lower.as_str() {
        "run_command" | "bash" | "shell" | "manage_task" | "command_status"
        | "send_command_input" => ToolKind::Shell,
        "read_file" | "view_file" | "view_file_outline" | "view_code_item" => ToolKind::Read,
        "edit_file"
        | "write_file"
        | "write_to_file"
        | "replace_file_content"
        | "multi_replace_file_content" => ToolKind::Edit,
        "grep_search" | "ripgrep" | "find_by_name" | "glob" | "list_dir" => ToolKind::Search,
        "search_web" | "web_search" | "read_url_content" | "fetch_url" => ToolKind::Web,
        "invoke_subagent" | "define_subagent" | "manage_subagents" | "send_message" | "swarm"
        | "run_workflow" => ToolKind::Agent,
        "update_steps" | "task_boundary" => ToolKind::Plan,
        "ask_question" => ToolKind::Question,
        "generate_image" => ToolKind::Image,
        _ => ToolKind::Other,
    };
    (raw.to_owned(), kind)
}

fn line_range(input: &Input) -> Option<String> {
    let start = input
        .get("StartLine")
        .or_else(|| input.get("start_line"))
        .and_then(Value::as_u64);
    let end = input
        .get("EndLine")
        .or_else(|| input.get("end_line"))
        .and_then(Value::as_u64);
    match (start, end) {
        (Some(s), Some(e)) => Some(format!("{s}–{e}")),
        (Some(s), None) => Some(format!("{s}–")),
        (None, Some(e)) => Some(format!("1–{e}")),
        (None, None) => None,
    }
}

fn current_step(input: &Input) -> Option<String> {
    let steps = input.get("steps")?.as_array()?;
    let active = steps
        .iter()
        .find(|step| step["status"] == "in_progress")
        .or(steps.last())?;
    Some(one_line(active["title"].as_str()?, TITLE))
}

fn first_question(input: &Input) -> Option<String> {
    let q = input.get("questions")?.get(0)?["question"].as_str()?;
    Some(one_line(q, TITLE))
}

fn initial_child(lower: &str, input: &Input) -> Option<String> {
    if lower == "send_message" {
        return field(input, &["Recipient", "recipient"]).map(str::to_owned);
    }
    None
}

/// Compute diffs for file-editing tools directly from their inputs.
pub fn edit_diff(raw_name: &str, input: &Input) -> Option<FileDiff> {
    let path = field(
        input,
        &[
            "Path",
            "TargetFile",
            "AbsolutePath",
            "path",
            "file_path",
            "filePath",
        ],
    )?;
    match raw_name.to_ascii_lowercase().as_str() {
        "write_file" | "write_to_file" => {
            let content = raw_field(input, &["Content", "CodeContent", "content"])?;
            let change = if input.get("Append").and_then(Value::as_bool) == Some(true) {
                Change::Update
            } else {
                Change::Create
            };
            Some(FileDiff::between(path, change, "", content))
        }
        "edit_file" | "replace_file_content" | "multi_replace_file_content" => {
            if let Some(edits) = input
                .get("Edits")
                .or_else(|| input.get("ReplacementChunks"))
                .and_then(Value::as_array)
            {
                let mut hunks = Vec::new();
                for edit in edits {
                    let old = edit
                        .get("Target")
                        .or_else(|| edit.get("TargetContent"))
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let new = edit
                        .get("Replacement")
                        .or_else(|| edit.get("ReplacementContent"))
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    hunks.extend(FileDiff::between("", Change::Update, old, new).hunks);
                }
                if !hunks.is_empty() {
                    return Some(FileDiff {
                        path: path.to_owned(),
                        change: Change::Update,
                        hunks,
                    });
                }
            }
            let old = raw_field(input, &["Target", "TargetContent", "old_str", "oldText"])?;
            let new = raw_field(
                input,
                &["Replacement", "ReplacementContent", "new_str", "newText"],
            )?;
            Some(FileDiff::between(path, Change::Update, old, new))
        }
        _ => None,
    }
}

fn planned_delta(lower: &str, input: &Input) -> Option<Delta> {
    let diff = edit_diff(lower, input)?;
    let delta = diff.delta();
    (delta.added > 0 || delta.removed > 0).then_some(delta)
}

/// Extract a sub agent conversation UUID from an `invoke_subagent` or `swarm`
/// tool result body when present.
pub fn result_child(raw_name: &str, output: &str) -> Option<String> {
    let lower = raw_name.to_ascii_lowercase();
    if !matches!(lower.as_str(), "invoke_subagent" | "swarm") {
        return None;
    }
    // Look for `"conversationId": "<uuid>"` or `conversation_id: <uuid>` or a
    // bare UUID mentioned after "conversation" / "id".
    for needle in ["conversationId", "conversation_id"] {
        if let Some(at) = output.find(needle) {
            let tail = &output[at + needle.len()..];
            if let Some(id) = first_uuid(tail) {
                return Some(id.to_owned());
            }
        }
    }
    None
}

fn first_uuid(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    if bytes.len() < 36 {
        return None;
    }
    for i in 0..=bytes.len() - 36 {
        let candidate = &bytes[i..i + 36];
        if candidate[8] == b'-'
            && candidate[13] == b'-'
            && candidate[18] == b'-'
            && candidate[23] == b'-'
            && candidate
                .iter()
                .enumerate()
                .all(|(pos, &b)| matches!(pos, 8 | 13 | 18 | 23) || b.is_ascii_hexdigit())
        {
            return std::str::from_utf8(candidate).ok();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn decodes_both_typed_and_stringified_args() {
        let raw = json!({
            "CommandLine": "\"cargo test\"",
            "WaitMsBeforeAsync": "5000",
            "toolSummary": "\"Run tests\""
        });
        let args = decode_args(Some(&raw), true);
        let tool = call("c1", "run_command", &args);
        assert_eq!(tool.kind, ToolKind::Shell);
        assert_eq!(tool.title, "Run tests");
        assert_eq!(tool.subtitle.as_deref(), Some("cargo test"));

        // Native `transcript_full.jsonl` strings that happen to parse as JSON
        // must remain strings.
        let native = json!({
            "Path": "config.toml",
            "Target": "true",
            "Replacement": "false"
        });
        let args = decode_args(Some(&native), false);
        assert_eq!(args.get("Target"), Some(&json!("true")));
        assert_eq!(args.get("Replacement"), Some(&json!("false")));
    }

    #[test]
    fn normalizes_mcp_tool_names() {
        let args = decode_args(Some(&json!({"query": "worktree"})), false);
        let direct = call("c1", "mcp_t3-code_tool_search", &args);
        assert_eq!(direct.kind, ToolKind::Mcp);
        assert_eq!(direct.name, "mcp__t3-code__tool_search");
        assert_eq!(direct.title, "worktree");

        let wrapped = decode_args(
            Some(&json!({
                "ServerName": "github",
                "ToolName": "create_issue",
                "Arguments": {"title": "Bug"}
            })),
            false,
        );
        let via = call("c2", "call_mcp_tool", &wrapped);
        assert_eq!(via.kind, ToolKind::Mcp);
        assert_eq!(via.name, "mcp__github__create_issue");
        assert_eq!(via.title, "Bug");
    }

    #[test]
    fn computes_deltas_for_single_and_multi_edits() {
        let multi = decode_args(
            Some(&json!({
                "Path": "src/lib.rs",
                "Edits": [
                    {"Target": "old1\nold2", "Replacement": "new1"},
                    {"Target": "a", "Replacement": "b\nc"}
                ]
            })),
            false,
        );
        let tool = call("e1", "edit_file", &multi);
        assert_eq!(tool.kind, ToolKind::Edit);
        assert_eq!(
            tool.delta,
            Some(Delta {
                added: 3,
                removed: 3
            })
        );
    }
}
