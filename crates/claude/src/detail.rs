//! The full content behind one item, read back from its lines.

use std::fmt::Write;
use std::fs;
use std::path::Component;
use std::path::Path;

use hh_core::blob::Blob;
use hh_core::*;
use serde::Deserialize;
use serde_json::Value;
use serde_json::value::RawValue;

use crate::prompt;
use crate::record::Line;
use crate::record::Part;
use crate::record::QueuedCommand;
use crate::record::decode_image;
use crate::record::image_refs;
use crate::record::parts;
use crate::record::text;
use crate::tools::BashEdit;
use crate::tools::Input;
use crate::tools::ToolOutcome;
use crate::tools::field;

pub fn blocks(home: &Path, source: &Source, item: &Item) -> Result<Vec<Block>> {
    let lines = jsonl::read_spans(&source.path, &item.spans)?;
    let lines: Vec<(Span, Line)> = item
        .spans
        .iter()
        .zip(&lines)
        .map(|(span, line)| Ok((*span, serde_json::from_slice(line)?)))
        .collect::<Result<_>>()?;
    match &item.body {
        Body::Tool(call) => Ok(tool(home, source, call, &lines)),
        Body::Notice(notice) => Ok(notice_body(notice, &lines)),
        _ => Ok(Vec::new()),
    }
}

pub fn image(path: &Path, blob: &BlobRef) -> Result<Blob> {
    let lines = jsonl::read_spans(path, &[blob.span])?;
    let line: Line = serde_json::from_slice(&lines[0])?;
    let queued = line
        .attachment
        .and_then(|raw| serde_json::from_str(raw.get()).ok());
    let content = match (&line.message, queued) {
        (Some(message), _) => Some(message.content),
        (None, Some(QueuedCommand { prompt, .. })) => Some(prompt),
        _ => None,
    };
    content
        .and_then(|content| decode_image(content, blob.index))
        .context("no such image")?
}

fn notice_body(notice: &Notice, lines: &[(Span, Line)]) -> Vec<Block> {
    let Some((_, line)) = lines.last().filter(|_| notice.expandable) else {
        return Vec::new();
    };
    let text = match (&line.message, line.attachment, line.content) {
        (Some(message), ..) => text(message.content),
        (None, Some(attachment), _) => serde_json::from_str::<QueuedCommand>(attachment.get())
            .map(|queued| text(queued.prompt))
            .unwrap_or_default(),
        (None, None, Some(content)) => text(content),
        _ => String::new(),
    };
    let role = Role::Output;
    match notice.kind {
        NoticeKind::Command => {
            let names = [
                "local-command-stdout",
                "local-command-stderr",
                "bash-stdout",
                "bash-stderr",
            ];
            let output = names.iter().filter_map(|name| prompt::tag(&text, name));
            let output: Vec<&str> = output.filter(|text| !text.is_empty()).collect();
            vec![Block::Output {
                role,
                text: output.join("\n"),
            }]
        }
        NoticeKind::Background => match prompt::tag(&text, "result") {
            Some(result) => vec![Block::Markdown {
                role,
                text: result.to_owned(),
            }],
            None => vec![Block::Output {
                role,
                text: untag(&text),
            }],
        },
        _ => vec![Block::Markdown { role, text }],
    }
}

/// `<status>completed</status>` as `status: completed`, one per line.
fn untag(notification: &str) -> String {
    let body = prompt::tag(notification, "task-notification").unwrap_or(notification);
    let mut out = String::new();
    for name in ["task-id", "status", "summary", "output-file"] {
        if let Some(value) = prompt::tag(body, name) {
            let _ = writeln!(out, "{name}: {value}");
        }
    }
    out
}

fn tool(home: &Path, source: &Source, call: &ToolCall, lines: &[(Span, Line)]) -> Vec<Block> {
    let Some(((_, first), rest)) = lines.split_first() else {
        return Vec::new();
    };
    let input = first
        .message
        .iter()
        .flat_map(|message| parts(message.content))
        .find_map(|part| match part {
            Part::ToolUse { id, input, .. } if id == call.call_id => {
                serde_json::from_str::<Input>(input.get()).ok()
            }
            _ => None,
        });
    let input = input.unwrap_or_default();

    let mut result = None;
    let mut outcome = ToolOutcome::default();
    let mut images = Vec::new();
    let mut companion = Vec::new();
    for (span, line) in rest {
        let Some(message) = &line.message else {
            continue;
        };
        for part in parts(message.content) {
            match part {
                Part::ToolResult {
                    call_id, content, ..
                } if call_id == call.call_id => {
                    result = content;
                    images = image_refs(*span, message.content, Some(call_id));
                    outcome = line
                        .tool_use_result
                        .and_then(|raw| serde_json::from_str(raw.get()).ok())
                        .unwrap_or_default();
                }
                Part::Text(text) if line.is_meta => {
                    companion.push(Block::Markdown {
                        role: Role::Output,
                        text: text.into_owned(),
                    });
                }
                _ => {}
            }
        }
    }
    let structured = rest.iter().find_map(|(_, line)| line.tool_use_result);
    let output = result.map(text).unwrap_or_default();

    let mut blocks = if matches!(call.status, ToolStatus::Error | ToolStatus::Denied) {
        let mut blocks = request(call, &input);
        blocks.push(Block::Output {
            role: Role::Error,
            text: untag_error(&output),
        });
        blocks
    } else {
        answered(call, &input, &output, structured, &mut outcome)
    };
    blocks.extend(images.into_iter().map(Block::Image));
    blocks.extend(saved_output(home, source, structured));
    blocks.append(&mut companion);
    blocks.retain(|block| !is_blank(block));
    blocks
}

/// Output that was too long for the thread: the file it was saved to, or the
/// part of it that was recorded when that file is gone.
fn saved_output(home: &Path, source: &Source, structured: Option<&RawValue>) -> Option<Block> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Saved {
        persisted_output_path: String,
        #[serde(default)]
        stdout: String,
    }
    let saved: Saved = serde_json::from_str(structured?.get()).ok()?;
    let file = session_file(home, source, &saved.persisted_output_path);
    Some(file.unwrap_or_else(|| output_text(&saved.stdout)))
}

/// Find a file in the directory of the session. The recorded path is absolute
/// and may come from another home or operating system, so only its part inside
/// that directory counts.
fn session_file(home: &Path, source: &Source, recorded: &str) -> Option<Block> {
    let projects = home.join("projects");
    let project = source.path.strip_prefix(&projects).ok()?.iter().next()?;
    let session = source.id.split('/').next()?;
    let parts: Vec<&str> = recorded.split(['/', '\\']).collect();
    let inside = &parts[parts.iter().rposition(|part| *part == session)? + 1..];
    let is_name = |part: &&str| {
        let mut components = Path::new(part).components();
        matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
    };
    if !inside.iter().all(is_name) {
        return None;
    }
    let mut path = projects.join(project).join(session);
    path.extend(inside);
    let metadata = fs::metadata(&path).ok().filter(fs::Metadata::is_file)?;
    Some(Block::File {
        path,
        bytes: Some(metadata.len()),
    })
}

fn untag_error(output: &str) -> String {
    prompt::tag(output, "tool_use_error")
        .unwrap_or(output)
        .to_owned()
}

fn is_blank(block: &Block) -> bool {
    match block {
        Block::Code { text, .. } | Block::Output { text, .. } | Block::Markdown { text, .. } => {
            text.trim().is_empty()
        }
        _ => false,
    }
}

fn code(lang: &str, text: &str) -> Block {
    Block::Code {
        role: Role::Input,
        lang: Some(lang.to_owned()),
        text: text.to_owned(),
    }
}

fn output_text(text: &str) -> Block {
    Block::Output {
        role: Role::Output,
        text: text.to_owned(),
    }
}

fn markdown(role: Role, text: impl Into<String>) -> Block {
    Block::Markdown {
        role,
        text: text.into(),
    }
}

/// Blocks for a call that succeeded or has no result yet.
fn answered(
    call: &ToolCall,
    input: &Input,
    output: &str,
    structured: Option<&RawValue>,
    outcome: &mut ToolOutcome,
) -> Vec<Block> {
    let path = field(input, "file_path")
        .or_else(|| field(input, "notebook_path"))
        .unwrap_or_default();
    match call.name.as_str() {
        "Read" | "NotebookRead" => {
            let text = without_line_numbers(output);
            vec![Block::Code {
                role: Role::Output,
                lang: extension(path),
                text,
            }]
        }
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => {
            let patch = outcome.structured_patch.take().unwrap_or_default();
            if patch.is_empty() {
                return request(call, input);
            }
            let hunks = patch.into_iter().map(Hunk::from).collect();
            vec![Block::Diff(FileDiff {
                path: path.to_owned(),
                change: Change::Update,
                hunks,
            })]
        }
        "WebSearch" => vec![search_results(structured).unwrap_or_else(|| output_text(output))],
        "WebFetch" => {
            let mut blocks = request(call, input);
            blocks.push(markdown(Role::Output, output));
            blocks
        }
        "Agent" | "Task" => {
            let report = agent_report(structured).unwrap_or_else(|| output.to_owned());
            let mut blocks = request(call, input);
            blocks.push(markdown(Role::Output, report));
            blocks
        }
        "AskUserQuestion" => {
            vec![answers(structured).unwrap_or_else(|| markdown(Role::Output, output))]
        }
        "TodoWrite" | "ExitPlanMode" => request(call, input),
        _ => {
            let mut blocks = request(call, input);
            blocks.push(generic_output(output));
            if let Some(edits) = outcome.bash_edit_diff.take() {
                blocks.extend(edits.files.into_iter().map(shell_edit));
            }
            blocks
        }
    }
}

/// The input of a call.
fn request(call: &ToolCall, input: &Input) -> Vec<Block> {
    let text = |name| field(input, name).unwrap_or_default();
    match call.name.as_str() {
        "Bash" | "Monitor" => vec![code("bash", text("command"))],
        "PowerShell" => vec![code("powershell", text("command"))],
        "Write" => {
            vec![Block::Diff(FileDiff::between(
                text("file_path"),
                Change::Create,
                "",
                text("content"),
            ))]
        }
        "Edit" => vec![Block::Diff(FileDiff::between(
            text("file_path"),
            Change::Update,
            text("old_string"),
            text("new_string"),
        ))],
        "MultiEdit" => {
            let edits = input
                .get("edits")
                .and_then(Value::as_array)
                .into_iter()
                .flatten();
            let text =
                |edit: &Value, name: &str| edit[name].as_str().unwrap_or_default().to_owned();
            let hunks = edits.flat_map(|edit| {
                let (old, new) = (text(edit, "old_string"), text(edit, "new_string"));
                FileDiff::between("", Change::Update, &old, &new).hunks
            });
            let path = field(input, "file_path").unwrap_or_default().to_owned();
            vec![Block::Diff(FileDiff {
                path,
                change: Change::Update,
                hunks: hunks.collect(),
            })]
        }
        "Agent" | "Task" | "WebFetch" => vec![markdown(Role::Input, text("prompt"))],
        "SendMessage" => {
            let message = field(input, "message").or_else(|| field(input, "content"));
            vec![markdown(Role::Input, message.unwrap_or_default())]
        }
        "ExitPlanMode" => vec![markdown(Role::Input, text("plan"))],
        "TodoWrite" => vec![markdown(Role::Input, todo_list(input))],
        _ => generic_input(input),
    }
}

/// Long strings read better as text than inside JSON.
fn generic_input(input: &Input) -> Vec<Block> {
    let is_long = |value: &Value| {
        value
            .as_str()
            .is_some_and(|text| text.contains('\n') || text.chars().count() > 100)
    };
    let (long, short): (Vec<_>, Vec<_>) = input.iter().partition(|(_, value)| is_long(value));
    let mut blocks = Vec::new();
    if !short.is_empty() {
        let short: serde_json::Map<_, _> = short
            .into_iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        blocks.push(code(
            "json",
            &serde_json::to_string_pretty(&short).unwrap_or_default(),
        ));
    }
    for (name, value) in long {
        let text = format!("**{name}**\n\n{}", value.as_str().unwrap_or_default());
        blocks.push(markdown(Role::Input, text));
    }
    blocks
}

fn generic_output(output: &str) -> Block {
    let trimmed = output.trim_start();
    if trimmed.starts_with(['{', '['])
        && let Ok(value) = serde_json::from_str::<Value>(trimmed)
        && let Ok(text) = serde_json::to_string_pretty(&value)
    {
        return Block::Code {
            role: Role::Output,
            lang: Some("json".into()),
            text,
        };
    }
    output_text(output)
}

fn shell_edit(edit: BashEdit) -> Block {
    Block::Diff(FileDiff {
        path: edit.file_path,
        change: Change::Update,
        hunks: edit.hunks.into_iter().map(Hunk::from).collect(),
    })
}

fn todo_list(input: &Input) -> String {
    let mut out = String::new();
    for todo in input
        .get("todos")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let mark = if todo["status"] == "completed" {
            'x'
        } else {
            ' '
        };
        let text = todo["content"].as_str().unwrap_or_default();
        let _ = match todo["status"].as_str() {
            Some("in_progress") => writeln!(out, "- [{mark}] **{text}**"),
            _ => writeln!(out, "- [{mark}] {text}"),
        };
    }
    out
}

fn search_results(structured: Option<&RawValue>) -> Option<Block> {
    #[derive(Deserialize)]
    struct Search {
        results: Vec<Found>,
    }
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Found {
        Links { content: Vec<Link> },
        Text(String),
        Other(serde::de::IgnoredAny),
    }
    #[derive(Deserialize)]
    struct Link {
        title: String,
        url: String,
    }
    let search: Search = serde_json::from_str(structured?.get()).ok()?;
    let mut out = String::new();
    for found in search.results {
        match found {
            Found::Links { content } => {
                for link in content {
                    let title = link.title.replace(['[', ']'], "");
                    let _ = writeln!(out, "- [{title}](<{}>)", link.url);
                }
            }
            Found::Text(text) => {
                let _ = writeln!(out, "\n{text}\n");
            }
            Found::Other(_) => {}
        }
    }
    Some(markdown(Role::Output, out))
}

/// The answer of a sub agent that ran in the foreground.
fn agent_report(structured: Option<&RawValue>) -> Option<String> {
    #[derive(Deserialize)]
    struct Report<'a> {
        #[serde(borrow)]
        content: &'a RawValue,
    }
    let report: Report = serde_json::from_str(structured?.get()).ok()?;
    let text = text(report.content);
    let end = text
        .find("</tools-used-before-summary>")
        .map(|at| at + 28)
        .unwrap_or(0);
    Some(text[end..].trim().to_owned()).filter(|text| !text.is_empty())
}

fn answers(structured: Option<&RawValue>) -> Option<Block> {
    #[derive(Deserialize)]
    struct Asked {
        questions: Vec<Question>,
        #[serde(default)]
        answers: serde_json::Map<String, Value>,
    }
    #[derive(Deserialize)]
    struct Question {
        question: String,
        #[serde(default)]
        options: Vec<Choice>,
    }
    #[derive(Deserialize)]
    struct Choice {
        label: String,
        #[serde(default)]
        description: String,
    }
    let asked: Asked = serde_json::from_str(structured?.get()).ok()?;
    let mut out = String::new();
    for Question { question, options } in asked.questions {
        let answer = asked
            .answers
            .get(&question)
            .and_then(Value::as_str)
            .unwrap_or_default();
        let _ = writeln!(out, "**{question}**\n");
        let mut listed = false;
        for Choice { label, description } in options {
            let chosen = answer.split(", ").any(|picked| picked == label) || answer == label;
            listed |= chosen;
            let mark = if chosen { 'x' } else { ' ' };
            let _ = writeln!(out, "- [{mark}] {label}: {description}");
        }
        if !listed && !answer.is_empty() {
            let _ = writeln!(out, "- [x] {answer}");
        }
        out.push('\n');
    }
    Some(markdown(Role::Output, out))
}

/// `Read` numbers its lines as `12→text` or `12<tab>text`.
fn without_line_numbers(output: &str) -> String {
    let strip = |line: &str| {
        let rest = line
            .trim_start()
            .trim_start_matches(|char: char| char.is_ascii_digit());
        let is_numbered = rest.len() < line.trim_start().len();
        let text = rest.strip_prefix('\t').or_else(|| rest.strip_prefix('→'));
        text.filter(|_| is_numbered).map(str::to_owned)
    };
    let output = prompt::strip(output);
    let lines: Vec<&str> = output.lines().collect();
    match lines.first().and_then(|line| strip(line)) {
        None => output,
        Some(_) => {
            let lines = lines
                .into_iter()
                .map(|line| strip(line).unwrap_or_else(|| line.to_owned()));
            lines.collect::<Vec<_>>().join("\n")
        }
    }
}

fn extension(path: &str) -> Option<String> {
    Some(Path::new(path).extension()?.to_str()?.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_line_numbers_from_files() {
        assert_eq!(
            without_line_numbers("1\tuse std;\n2\t\n10\t  x"),
            "use std;\n\n  x"
        );
        assert_eq!(without_line_numbers("     1→use std;"), "use std;");
        assert_eq!(without_line_numbers("plain 1\ttext"), "plain 1\ttext");
    }
}
