use hh_core::BlobRef;
use hh_core::Block;
use hh_core::Body;
use hh_core::Context;
use hh_core::Item;
use hh_core::NoticeKind;
use hh_core::Result;
use hh_core::Role;
use hh_core::Source;
use hh_core::Span;
use hh_core::ToolKind;
use hh_core::ToolStatus;
use hh_core::blob::Blob;
use hh_core::blob::pixel_size;
use serde::Deserialize;
use serde_json::Value;
use serde_json::value::RawValue;

use crate::patch;
use crate::records;
use crate::rollout::Thread;
use crate::tools;
use crate::tools::string;

fn image_data(v: &Value) -> Vec<(&str, &str)> {
    let mut data = Vec::new();
    for parts in [
        &v["content"],
        &v["images"],
        &v["output"],
        &v["result"]["content"],
    ] {
        for part in parts.as_array().into_iter().flatten() {
            let url = part
                .as_str()
                .or_else(|| part["image_url"].as_str())
                .or_else(|| part["url"].as_str());
            if let Some(image) = url.and_then(Blob::split_data_url) {
                data.push(image)
            } else if let (Some(mime), Some(base64)) =
                (part["mimeType"].as_str(), part["data"].as_str())
                && mime.starts_with("image/")
            {
                data.push((mime, base64))
            }
        }
    }
    if (v["type"] == "image_generation_call" || v["kind"] == "image_gen.generation")
        && let Some(base64) = v["result"].as_str().filter(|s| !s.is_empty())
    {
        let mime = if base64.starts_with("/9j/") {
            "image/jpeg"
        } else if base64.starts_with("UklGR") {
            "image/webp"
        } else {
            "image/png"
        };
        data.push(Blob::split_data_url(base64).unwrap_or((mime, base64)));
    }
    data
}

pub(crate) fn images(v: &Value, span: Span) -> Vec<BlobRef> {
    image_data(v)
        .into_iter()
        .enumerate()
        .map(|(index, (mime, base64))| BlobRef {
            span,
            index: index as u32,
            media_type: mime.to_owned(),
            size: pixel_size(base64),
        })
        .collect()
}

fn payload(line: &Value) -> &Value {
    let v = line.get("payload").unwrap_or(line);
    if v["type"] == "item_completed" {
        &v["item"]
    } else {
        v
    }
}

pub(crate) fn blob(source: &Source, thread: &Thread, blob: &BlobRef) -> Result<Blob> {
    let line: Value = serde_json::from_slice(&thread.read(source, blob.span)?)?;
    let (mime, data) = image_data(payload(&line))
        .get(blob.index as usize)
        .copied()
        .context("image missing from rollout")?;
    Blob::decode(mime, data)
}

fn code(blocks: &mut Vec<Block>, text: &str, lang: Option<&str>) {
    if !text.is_empty() {
        blocks.push(Block::Code {
            role: Role::Input,
            text: text.to_owned(),
            lang: lang.map(str::to_owned),
        });
    }
}

fn output(blocks: &mut Vec<Block>, role: Role, text: &str) {
    if !text.is_empty() {
        blocks.push(Block::Output {
            role,
            text: text.to_owned(),
        });
    }
}

fn json(blocks: &mut Vec<Block>, role: Role, v: &Value) {
    if !v.is_null() {
        blocks.push(Block::Code {
            role,
            lang: Some("json".into()),
            text: serde_json::to_string_pretty(v).unwrap_or_default(),
        });
    }
}

fn same_directory(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        let normalize = |path: &str| path.replace('/', "\\").to_lowercase();
        normalize(a) == normalize(b)
    } else {
        a == b
    }
}

fn shell_input(blocks: &mut Vec<Block>, args: &Value, command: &str, thread_cwd: Option<&str>) {
    if let Some(cwd) = tools::first(args, &["workdir", "cwd"])
        && !thread_cwd.is_some_and(|base| same_directory(base, cwd))
    {
        code(blocks, &format!("# in {cwd}\n{command}"), Some("shell"));
    } else {
        code(blocks, command, Some("shell"));
    }
}

fn exit_code(blocks: &mut Vec<Block>, role: Role, v: &Value) {
    if let Some(exit) = v["exit_code"]
        .as_i64()
        .or_else(|| v["metadata"]["exit_code"].as_i64())
        .filter(|&code| code != 0)
    {
        output(blocks, role, &format!("Exit code: {exit}"));
    }
}

fn command_output(blocks: &mut Vec<Block>, role: Role, v: &Value) {
    exit_code(blocks, role, v);
    if let Some(s) = v["aggregated_output"].as_str().filter(|s| !s.is_empty()) {
        output(blocks, role, s)
    } else {
        output(blocks, role, string(v, "stdout"));
        output(blocks, Role::Error, string(v, "stderr"));
    }
}

fn result(blocks: &mut Vec<Block>, role: Role, value: &Value) {
    if value.is_object() {
        if let Some(s) = value["output"].as_str() {
            exit_code(blocks, role, value);
            output(blocks, role, s);
        } else {
            json(blocks, role, value);
        }
        return;
    }
    for text in crate::output::parts(value) {
        if text.starts_with('{')
            && let Ok(v) = serde_json::from_str::<Value>(text)
            && let Some(s) = v["output"].as_str()
        {
            exit_code(blocks, role, &v);
            output(blocks, role, s);
        } else if let Some(line) = text
            .split_inclusive('\n')
            .take_while(|line| {
                [
                    "Chunk ID:",
                    "Wall time:",
                    "Exit code:",
                    "Process exited with code ",
                ]
                .iter()
                .any(|prefix| line.starts_with(prefix))
            })
            .find(|line| {
                matches!(
                    line.trim_end(),
                    "Exit code: 0" | "Process exited with code 0"
                )
            })
        {
            output(blocks, role, &text.replacen(line, "", 1));
        } else {
            output(blocks, role, text);
        }
    }
}

fn tool(
    blocks: &mut Vec<Block>,
    v: &Value,
    role: Role,
    has_completion: bool,
    thread_cwd: Option<&str>,
) {
    let ty = string(v, "type");
    match ty {
        "function_call" | "custom_tool_call" | "local_shell_call" | "tool_search_call" => {
            if has_completion {
                return;
            }
            let args = tools::arguments(v);
            let name = string(v, "name");
            let raw = args.as_str().unwrap_or_default();
            if name == "apply_patch" {
                let input = args["patch"]
                    .as_str()
                    .or_else(|| args["input"].as_str())
                    .unwrap_or(raw);
                let changes = patch::parse(input);
                if changes.is_empty() {
                    code(blocks, input, None)
                } else {
                    blocks.extend(changes.into_iter().map(Block::Diff))
                }
            } else if matches!(name, "exec" | "code_mode" | "exec_js") {
                let raw = args["code"]
                    .as_str()
                    .or_else(|| args["script"].as_str())
                    .unwrap_or(raw);
                if let Some(("apply_patch", patch)) = tools::nested(raw)
                    && let files = patch::parse(&patch)
                    && !files.is_empty()
                {
                    blocks.extend(files.into_iter().map(Block::Diff));
                } else {
                    code(blocks, raw, Some("javascript"))
                }
            } else if tools::kind(name, "") == ToolKind::Shell || ty == "local_shell_call" {
                let cmd = tools::command(args.get("cmd").unwrap_or(&args["command"]));
                if cmd.is_empty() {
                    json(blocks, Role::Input, &args)
                } else {
                    shell_input(blocks, &args, &cmd, thread_cwd)
                }
            } else if args.is_string() {
                code(blocks, raw, None)
            } else {
                json(blocks, Role::Input, &args)
            }
        }
        "function_call_output" | "custom_tool_call_output" | "local_shell_call_output" => {
            if !has_completion {
                result(blocks, role, &v["output"])
            }
        }
        "tool_search_output" => json(blocks, role, &v["tools"]),
        "CommandExecution" | "exec_command_end" => {
            shell_input(blocks, v, &tools::command(&v["command"]), thread_cwd);
            command_output(blocks, role, v);
        }
        "FileChange" | "patch_apply_end" => {
            blocks.extend(patch::changes(&v["changes"]).into_iter().map(Block::Diff));
            output(blocks, role, string(v, "stdout"));
            output(blocks, Role::Error, string(v, "stderr"));
        }
        "McpToolCall" | "mcp_tool_call_end" => {
            json(
                blocks,
                Role::Input,
                &v.get("invocation").unwrap_or(v)["arguments"],
            );
            result(blocks, role, &v["result"]["content"]);
            if !v["result"]["structuredContent"].is_null() {
                json(blocks, role, &v["result"]["structuredContent"])
            }
            if !v["error"].is_null() {
                json(blocks, Role::Error, &v["error"])
            }
        }
        "image_generation_call" => code(blocks, string(v, "revised_prompt"), None),
        "ImageView" | "view_image_tool_call" => code(blocks, string(v, "path"), None),
        "Plan" => blocks.push(Block::Markdown {
            role: Role::Input,
            text: string(v, "text").to_owned(),
        }),
        "Extension" if v["kind"] == "image_gen.generation" => {
            code(blocks, string(v, "revisedPrompt"), None);
            output(blocks, role, string(v, "savedPath"));
            json(blocks, Role::Error, &v["failure"]);
        }
        "WebSearch" | "Extension" | "web_search_call" | "web_search_end"
            if !has_completion || ty != "web_search_call" =>
        {
            json(blocks, Role::Input, &v["action"]);
            json(blocks, role, &v["results"]);
        }
        _ => {}
    }
}

pub(crate) fn blocks(source: &Source, thread: &Thread, item: &Item) -> Result<Vec<Block>> {
    let mut blocks = Vec::new();
    match &item.body {
        Body::Notice(n) if n.expandable => {
            for &span in &item.spans {
                #[derive(Deserialize)]
                struct Line<'a> {
                    #[serde(borrow)]
                    payload: &'a RawValue,
                }
                let bytes = thread.read(source, span)?;
                let line: Line = serde_json::from_slice(&bytes)?;
                let text = if n.kind == NoticeKind::Compaction {
                    records::summary(line.payload.get())
                } else if n.kind == NoticeKind::Error {
                    let v: Value = serde_json::from_str(line.payload.get())?;
                    records::error_message(&v["error"])
                        .or_else(|| records::error_message(&v))
                        .map(str::to_owned)
                } else {
                    let v: Value = serde_json::from_str(line.payload.get())?;
                    v["message"]
                        .as_str()
                        .or_else(|| v["content"][0]["text"].as_str())
                        .map(|s| {
                            s.split_once("\nPayload:\n")
                                .map_or(s, |(_, body)| body)
                                .to_owned()
                        })
                };
                if let Some(text) = text {
                    blocks.push(Block::Markdown {
                        role: Role::Output,
                        text,
                    });
                }
            }
        }
        Body::Tool(call) => {
            let role = if matches!(call.status, ToolStatus::Denied | ToolStatus::Error) {
                Role::Error
            } else {
                Role::Output
            };
            let lines = item
                .spans
                .iter()
                .map(|&span| -> Result<_> {
                    let line: Value = serde_json::from_slice(&thread.read(source, span)?)?;
                    Ok((span, line))
                })
                .collect::<Result<Vec<_>>>()?;
            let image_index = if call.name == "view_image" {
                item.spans
                    .first()
                    .and_then(|s| thread.image_indices.read().unwrap().get(&s.offset).copied())
            } else {
                None
            };
            let has_completion = lines.iter().any(|(_, l)| l["type"] == "event_msg");
            for (span, line) in lines {
                let v = payload(&line);
                tool(&mut blocks, v, role, has_completion, thread.cwd.as_deref());
                if !blocks.iter().any(|b| matches!(b, Block::Image(_))) {
                    if let Some(index) = image_index {
                        if let Some((mime, base64)) = image_data(v).get(index).copied() {
                            blocks.push(Block::Image(BlobRef {
                                span,
                                index: index as u32,
                                media_type: mime.to_owned(),
                                size: pixel_size(base64),
                            }));
                        }
                    } else {
                        blocks.extend(images(v, span).into_iter().map(Block::Image));
                    }
                }
            }
        }
        _ => {}
    }
    Ok(blocks)
}
