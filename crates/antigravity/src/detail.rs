//! On-demand detail blocks and image loading for Antigravity items.

use std::ffi::OsStr;
use std::fmt::Write;
use std::fs;
use std::path::Path;

use hh_core::blob::Blob;
use hh_core::*;
use serde_json::Value;

use crate::db;
use crate::prompt;
use crate::timeline::StepLine;
use crate::timeline::media_refs;
use crate::timeline::resolve_brain_file;
use crate::tools;

pub fn blocks(home: &Path, source: &Source, item: &Item) -> Result<Vec<Block>> {
    if item.spans.is_empty() {
        return Ok(Vec::new());
    }
    if source.path.extension() == Some(OsStr::new("db")) || item.spans[0].len == 0 {
        return db_blocks(home, source, item);
    }
    let raw = jsonl::read_spans(&source.path, &item.spans)?;
    let steps: Vec<(Span, StepLine)> = item
        .spans
        .iter()
        .zip(&raw)
        .map(|(span, line)| Ok((*span, serde_json::from_slice(line)?)))
        .collect::<Result<_>>()?;
    match &item.body {
        Body::Tool(call) => Ok(tool_blocks(home, source, call, &steps)),
        Body::Notice(notice) => Ok(notice_blocks(notice, &steps)),
        _ => Ok(Vec::new()),
    }
}

pub fn image(home: &Path, source: &Source, blob: &BlobRef) -> Result<Blob> {
    anyhow::ensure!(
        source.path.extension() != Some(OsStr::new("db")),
        "images are unavailable without a JSONL transcript"
    );
    let lines = jsonl::read_spans(&source.path, &[blob.span])?;
    let step: StepLine = serde_json::from_slice(&lines[0])?;
    let media = step
        .media
        .as_deref()
        .and_then(|list| list.get(blob.index as usize))
        .context("no such image")?;
    let path = resolve_brain_file(home, &source.id, &media.uri)
        .context("image file is outside the session or missing")?;
    let bytes = fs::read(&path).with_context(|| format!("read {}", path.display()))?;
    let media_type = if media.mime_type.is_empty() {
        "image/png".to_owned()
    } else {
        media.mime_type.clone()
    };
    Ok(Blob { media_type, bytes })
}

fn notice_blocks(notice: &Notice, steps: &[(Span, StepLine)]) -> Vec<Block> {
    let Some((_, step)) = steps.last().filter(|_| notice.expandable) else {
        return Vec::new();
    };
    let text = match notice.kind {
        NoticeKind::Error => step
            .error
            .as_deref()
            .or(step.content.as_deref())
            .unwrap_or_default()
            .trim()
            .to_owned(),
        NoticeKind::Background => {
            let content = step.content.as_deref().unwrap_or_default();
            match prompt::classify_system(content, false) {
                prompt::SystemKind::Background { body, .. } => body,
                _ => content.trim().to_owned(),
            }
        }
        _ => step
            .content
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_owned(),
    };
    if text.is_empty() {
        return Vec::new();
    }
    match notice.kind {
        NoticeKind::Compaction => vec![Block::Markdown {
            role: Role::Output,
            text,
        }],
        NoticeKind::Error => vec![Block::Output {
            role: Role::Error,
            text,
        }],
        _ => vec![Block::Output {
            role: Role::Output,
            text,
        }],
    }
}

fn tool_blocks(
    home: &Path,
    source: &Source,
    call: &ToolCall,
    steps: &[(Span, StepLine)],
) -> Vec<Block> {
    let Some(((_, planner), rest)) = steps.split_first() else {
        return Vec::new();
    };
    let call_idx = call
        .call_id
        .rsplit_once(':')
        .and_then(|(_, idx)| idx.parse::<usize>().ok())
        .unwrap_or(0);
    let raw_call = planner
        .tool_calls
        .as_deref()
        .and_then(|list| list.get(call_idx));
    let raw_name = raw_call.map(|c| c.name.as_str()).unwrap_or(&call.name);
    let is_compact = source.path.file_name() == Some(OsStr::new("transcript.jsonl"));
    let input = tools::decode_args(raw_call.and_then(|c| c.args.as_ref()), is_compact);

    let (result_span, result_step) = rest.first().map(|(s, step)| (*s, step)).unzip();
    let (body, _) = result_step
        .and_then(|r| r.content.as_deref())
        .map(prompt::strip_step_timestamps)
        .unwrap_or(("", None));
    let error_text = result_step
        .and_then(|r| r.error.as_deref())
        .unwrap_or_default();
    let output = if matches!(call.status, ToolStatus::Error | ToolStatus::Denied) {
        if !error_text.trim().is_empty() {
            error_text
        } else {
            body
        }
    } else {
        body
    };

    let mut blocks = if matches!(call.status, ToolStatus::Error | ToolStatus::Denied) {
        let mut blocks = request_blocks(raw_name, &input);
        blocks.push(Block::Output {
            role: Role::Error,
            text: output.trim().to_owned(),
        });
        blocks
    } else {
        answered_blocks(raw_name, &input, output)
    };

    if let (Some(span), Some(res)) = (result_span, result_step) {
        let images = media_refs(home, &source.id, span, res.media.as_deref());
        blocks.extend(images.into_iter().map(Block::Image));
        if let Some(saved) = saved_step_output(home, &source.id, res.step_index, body) {
            blocks.push(saved);
        }
    }

    blocks.retain(|block| !is_blank(block));
    blocks
}

fn db_blocks(home: &Path, source: &Source, item: &Item) -> Result<Vec<Block>> {
    let db_path = home.join("conversations").join(format!("{}.db", source.id));
    let Some((_temp, db)) = db::open_conversation(&db_path)? else {
        anyhow::bail!("missing {}", db_path.display());
    };
    let mut steps: Vec<Option<db::DbStep>> = Vec::with_capacity(item.spans.len());
    for span in &item.spans {
        steps.push(db::read_db_step_from(&db, span.offset)?);
    }
    match &item.body {
        Body::Tool(call) => {
            let Some(planner) = steps.first().and_then(Option::as_ref) else {
                return Ok(Vec::new());
            };
            let call_idx = call
                .call_id
                .rsplit_once(':')
                .and_then(|(_, idx)| idx.parse::<usize>().ok())
                .unwrap_or(0);
            let raw_call = planner.tool_calls.get(call_idx);
            let raw_name = raw_call.map(|c| c.name.as_str()).unwrap_or(&call.name);
            let input = tools::decode_args(raw_call.map(|c| &c.args), false);
            let output = steps
                .get(1)
                .and_then(Option::as_ref)
                .and_then(|r| r.content.as_deref())
                .unwrap_or_default();
            let mut blocks = if matches!(call.status, ToolStatus::Error | ToolStatus::Denied) {
                let mut blocks = request_blocks(raw_name, &input);
                blocks.push(Block::Output {
                    role: Role::Error,
                    text: output.trim().to_owned(),
                });
                blocks
            } else {
                answered_blocks(raw_name, &input, output)
            };
            blocks.retain(|block| !is_blank(block));
            Ok(blocks)
        }
        Body::Notice(notice) => {
            let Some(step) = steps
                .last()
                .and_then(Option::as_ref)
                .filter(|_| notice.expandable)
            else {
                return Ok(Vec::new());
            };
            let text = step
                .error
                .as_deref()
                .or(step.content.as_deref())
                .unwrap_or_default()
                .trim()
                .to_owned();
            if text.is_empty() {
                return Ok(Vec::new());
            }
            let block = match notice.kind {
                NoticeKind::Compaction => Block::Markdown {
                    role: Role::Output,
                    text,
                },
                NoticeKind::Error => Block::Output {
                    role: Role::Error,
                    text,
                },
                _ => Block::Output {
                    role: Role::Output,
                    text,
                },
            };
            Ok(vec![block])
        }
        _ => Ok(Vec::new()),
    }
}

/// Detect truncated tool output saved under
/// `brain/<id>/.system_generated/steps/<step_index>/output.txt`.
fn saved_step_output(home: &Path, thread_id: &str, step_index: u64, body: &str) -> Option<Block> {
    if !body.contains("output.txt") && !body.contains("truncated") {
        return None;
    }
    let rel_uri = format!("brain/{thread_id}/.system_generated/steps/{step_index}/output.txt");
    let path = resolve_brain_file(home, thread_id, &rel_uri)?;
    let bytes = fs::metadata(&path).ok()?.len();
    Some(Block::File {
        path,
        bytes: Some(bytes),
    })
}

fn answered_blocks(raw_name: &str, input: &tools::Input, output: &str) -> Vec<Block> {
    let lower = raw_name.to_ascii_lowercase();
    let path = tools::field(
        input,
        &[
            "Path",
            "TargetFile",
            "AbsolutePath",
            "File",
            "path",
            "file_path",
            "filePath",
        ],
    )
    .unwrap_or_default();
    match lower.as_str() {
        "read_file" | "view_file" | "view_code_item" => {
            let text = strip_showing_header(output);
            vec![Block::Code {
                role: Role::Output,
                lang: extension(path),
                text: text.to_owned(),
            }]
        }
        "edit_file"
        | "write_file"
        | "write_to_file"
        | "replace_file_content"
        | "multi_replace_file_content" => {
            if let Some(diff) = tools::edit_diff(raw_name, input) {
                return vec![Block::Diff(diff)];
            }
            let mut blocks = request_blocks(raw_name, input);
            blocks.push(generic_output(output));
            blocks
        }
        "update_steps" => request_blocks(raw_name, input),
        "invoke_subagent" | "send_message" | "swarm" => {
            let mut blocks = request_blocks(raw_name, input);
            if !output.trim().is_empty() {
                blocks.push(Block::Markdown {
                    role: Role::Output,
                    text: output.trim().to_owned(),
                });
            }
            blocks
        }
        "search_web" | "web_search" | "read_url_content" | "fetch_url" => {
            vec![Block::Markdown {
                role: Role::Output,
                text: output.trim().to_owned(),
            }]
        }
        "call_mcp_tool" => {
            let args = input
                .get("Arguments")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let mut blocks = generic_input(&args);
            blocks.push(generic_output(output));
            blocks
        }
        _ => {
            let mut blocks = request_blocks(raw_name, input);
            blocks.push(generic_output(output));
            blocks
        }
    }
}

fn request_blocks(raw_name: &str, input: &tools::Input) -> Vec<Block> {
    let lower = raw_name.to_ascii_lowercase();
    match lower.as_str() {
        "run_command" | "bash" | "shell" => {
            let cmd = tools::field(
                input,
                &[
                    "CommandLine",
                    "command_line",
                    "commandLine",
                    "command",
                    "cmd",
                ],
            )
            .unwrap_or_default();
            vec![Block::Code {
                role: Role::Input,
                lang: Some("bash".into()),
                text: cmd.to_owned(),
            }]
        }
        "edit_file"
        | "write_file"
        | "write_to_file"
        | "replace_file_content"
        | "multi_replace_file_content" => tools::edit_diff(raw_name, input)
            .map(|diff| vec![Block::Diff(diff)])
            .unwrap_or_else(|| generic_input(input)),
        "update_steps" => vec![Block::Markdown {
            role: Role::Input,
            text: format_steps(input),
        }],
        "ask_question" => vec![Block::Markdown {
            role: Role::Input,
            text: format_questions(input),
        }],
        "invoke_subagent" => {
            let prompt = tools::field(input, &["Prompt", "prompt"]).unwrap_or_default();
            vec![Block::Markdown {
                role: Role::Input,
                text: prompt.to_owned(),
            }]
        }
        "send_message" => {
            let msg = tools::field(input, &["Message", "message", "content"]).unwrap_or_default();
            vec![Block::Markdown {
                role: Role::Input,
                text: msg.to_owned(),
            }]
        }
        "swarm" => {
            if let Some(brief) = tools::field(input, &["brief", "Brief"]) {
                vec![Block::Markdown {
                    role: Role::Input,
                    text: brief.to_owned(),
                }]
            } else {
                generic_input(input)
            }
        }
        _ => generic_input(input),
    }
}

fn format_steps(input: &tools::Input) -> String {
    let mut out = String::new();
    for step in input
        .get("steps")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let status = step["status"].as_str().unwrap_or_default();
        let mark = if status == "done" || status == "completed" {
            'x'
        } else {
            ' '
        };
        let title = step["title"].as_str().unwrap_or_default();
        let _ = match status {
            "in_progress" => writeln!(out, "- [{mark}] **{title}**"),
            "skipped" => writeln!(out, "- [{mark}] ~~{title}~~"),
            _ => writeln!(out, "- [{mark}] {title}"),
        };
    }
    out
}

fn format_questions(input: &tools::Input) -> String {
    let mut out = String::new();
    for q in input
        .get("questions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(question) = q["question"].as_str() {
            let _ = writeln!(out, "**{question}**\n");
        }
        for opt in q["options"].as_array().into_iter().flatten() {
            if let Some(text) = opt.as_str() {
                let _ = writeln!(out, "- {text}");
            }
        }
        out.push('\n');
    }
    out
}

fn generic_input(input: &tools::Input) -> Vec<Block> {
    let is_long = |value: &Value| {
        value
            .as_str()
            .is_some_and(|text| text.contains('\n') || text.chars().count() > 100)
    };
    let (long, short): (Vec<_>, Vec<_>) = input
        .iter()
        .filter(|(k, _)| k.as_str() != "toolSummary")
        .partition(|(_, value)| is_long(value));
    let mut blocks = Vec::new();
    if !short.is_empty() {
        let short: serde_json::Map<_, _> = short
            .into_iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        blocks.push(Block::Code {
            role: Role::Input,
            lang: Some("json".into()),
            text: serde_json::to_string_pretty(&short).unwrap_or_default(),
        });
    }
    for (name, value) in long {
        let text = format!("**{name}**\n\n{}", value.as_str().unwrap_or_default());
        blocks.push(Block::Markdown {
            role: Role::Input,
            text,
        });
    }
    blocks
}

fn generic_output(output: &str) -> Block {
    let trimmed = output.trim();
    if trimmed.starts_with(['{', '['])
        && let Ok(value) = serde_json::from_str::<Value>(trimmed)
        && let Ok(pretty) = serde_json::to_string_pretty(&value)
    {
        return Block::Code {
            role: Role::Output,
            lang: Some("json".into()),
            text: pretty,
        };
    }
    Block::Output {
        role: Role::Output,
        text: trimmed.to_owned(),
    }
}

/// Remove the leading `Showing lines 1-50 of 50\n` banner that `read_file`
/// prepends to file contents.
fn strip_showing_header(output: &str) -> &str {
    let trimmed = output.trim_start_matches('\r');
    if let Some((first, rest)) = trimmed.split_once('\n')
        && (first.starts_with("Showing lines ") || first.starts_with("Partial read (lines "))
    {
        return rest;
    }
    output
}

fn extension(path: &str) -> Option<String> {
    Some(Path::new(path).extension()?.to_str()?.to_ascii_lowercase())
}

fn is_blank(block: &Block) -> bool {
    match block {
        Block::Code { text, .. } | Block::Output { text, .. } | Block::Markdown { text, .. } => {
            text.trim().is_empty()
        }
        _ => false,
    }
}
