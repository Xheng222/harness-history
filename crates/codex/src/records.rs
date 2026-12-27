use hh_core::Author;
use hh_core::Body;
use hh_core::Head;
use hh_core::Millis;
use hh_core::Notice;
use hh_core::NoticeKind;
use hh_core::Prompt;
use hh_core::Span;
use hh_core::ToolCall;
use hh_core::ToolKind;
use hh_core::Usage;
use hh_core::text::millis;
use hh_core::text::one_line;
use serde::Deserialize;
use serde_json::Value;
use serde_json::value::RawValue;

use crate::detail;
use crate::output::Output;
use crate::output::{self};
use crate::tools::string;
use crate::tools::{self};

pub(crate) struct Record {
    pub at: Option<Millis>,
    pub span: Span,
    pub event: Event,
}

pub(crate) enum Event {
    Meta {
        head: Box<Head>,
        subagent: bool,
        fork: bool,
    },
    Start,
    Model(String),
    Tier(Tier),
    Message(Body, Origin),
    Encrypted(crate::mail::Address),
    Call(ToolCall, Option<Box<Value>>),
    Complete(ToolCall, Option<Box<Value>>),
    Output(Output),
    Link {
        call: String,
        child: String,
        path: String,
    },
    Notice(Notice),
    Rollback(usize),
    Usage {
        total: Usage,
        last: Option<Usage>,
        thread: bool,
        model: Option<String>,
    },
    Error(String),
    End(Option<String>),
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Tier {
    #[default]
    Standard,
    Fast,
    Unknown,
}

#[derive(PartialEq, Eq, Clone, Copy)]
pub(crate) enum Origin {
    Response,
    Projected,
    Legacy,
    Agent,
}

#[derive(Deserialize)]
struct Line<'a> {
    timestamp: Option<&'a str>,
    #[serde(rename = "type")]
    kind: &'a str,
    ordinal: Option<u64>,
    #[serde(borrow)]
    payload: &'a RawValue,
}

#[derive(Deserialize)]
struct Tag<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Metadata {
    id: String,
    cwd: Option<String>,
    cli_version: Option<String>,
    timestamp: Option<String>,
    originator: Option<String>,
    source: Value,
    git: Value,
    title: Option<String>,
    forked_from_id: Option<String>,
    history_base: Option<Value>,
}

fn meta(raw: &str, id: &str) -> Option<Event> {
    let v: Metadata = serde_json::from_str(raw).ok()?;
    if !v.id.is_empty() && v.id != id {
        return None;
    }
    let head = Head {
        cwd: v.cwd,
        version: v.cli_version,
        title: v.title,
        branch: v.git["branch"].as_str().map(str::to_owned),
        client: v.source.as_str().map(str::to_owned).or(v.originator),
        started_at: v.timestamp.as_deref().and_then(millis),
        ..Head::default()
    };
    Some(Event::Meta {
        head: Box::new(head),
        subagent: v.source.get("subagent").is_some(),
        fork: v.forked_from_id.is_some() || v.history_base.is_some(),
    })
}

pub(crate) fn decode(span: Span, line: &[u8], id: &str, skip: u64, search: bool) -> Option<Record> {
    // Copied prefixes can contain megabytes of encrypted context per line.
    if skip > 0 && span.offset != 0 {
        let prefix = &line[..line.len().min(128)];
        const ORDINAL: &[u8] = b",\"ordinal\":";
        if let Some(start) = memchr::memmem::find(prefix, ORDINAL)
            && let Some(number) = prefix[start + ORDINAL.len()..].split(|b| *b == b',').next()
            && std::str::from_utf8(number)
                .ok()
                .and_then(|n| n.parse::<u64>().ok())
                .is_some_and(|o| o < skip)
        {
            return None;
        }
    }
    let Ok(record) = serde_json::from_slice::<Line>(line) else {
        // Early JSONL files stored the metadata and response items directly.
        let value: Value = serde_json::from_slice(line).ok()?;
        let at = value["timestamp"].as_str().and_then(millis);
        let event = if value["id"] == id && value.get("type").is_none() {
            meta(std::str::from_utf8(line).ok()?, id)?
        } else {
            response(&value, span, search)?
        };
        return Some(Record { at, span, event });
    };
    let raw = record.payload.get();
    let event = match record.kind {
        "session_meta" => meta(raw, id)?,
        _ if record.ordinal.is_some_and(|ord| ord < skip) => return None,
        "world_state" | "inter_agent_communication_metadata" => return None,
        "turn_context" => {
            #[derive(Deserialize)]
            struct Context {
                model: String,
            }
            Event::Model(serde_json::from_str::<Context>(raw).ok()?.model)
        }
        "compacted" => notice(NoticeKind::Compaction, "", summary(raw).is_some()),
        "token_usage_record" => {
            #[derive(Deserialize)]
            struct Tokens<'a> {
                thread_id: Option<&'a str>,
                thread_token_usage: Value,
                usage: Option<Value>,
                model: Option<Value>,
            }
            let v: Tokens = serde_json::from_str(raw).ok()?;
            if v.thread_id.is_some_and(|thread| thread != id) {
                return None;
            }
            Event::Usage {
                total: usage(&v.thread_token_usage)?,
                last: v.usage.as_ref().and_then(usage),
                thread: true,
                model: match v.model {
                    Some(Value::String(name)) if !name.is_empty() => Some(name),
                    _ => None,
                },
            }
        }
        "event_msg" | "response_item" => {
            let ty = raw
                .strip_prefix(r#"{"type":""#)
                .and_then(|s| s.split_once('"'))
                .map(|(ty, _)| ty)
                .or_else(|| serde_json::from_str::<Tag>(raw).ok().map(|tag| tag.kind))?;
            match ty {
                "custom_tool_call_output" if let Some(out) = output::code_output(raw, search) => {
                    Event::Output(out)
                }
                "item_completed"
                    if !search
                        && raw
                            .get(..raw.floor_char_boundary(512))
                            .is_some_and(|prefix| prefix.contains("\"CommandExecution\""))
                        && let Some(call) = tools::command_header(raw) =>
                {
                    Event::Complete(call, None)
                }
                "reasoning" => {
                    #[derive(Deserialize)]
                    struct Reasoning {
                        summary: Value,
                    }
                    let reasoning: Reasoning = serde_json::from_str(raw).ok()?;
                    thinking(content(&reasoning.summary), None, Origin::Response)?
                }
                "task_started" | "turn_started" => Event::Start,
                "task_complete" | "turn_complete" => {
                    #[derive(Deserialize)]
                    struct End {
                        error: Option<Value>,
                    }
                    let end: End = serde_json::from_str(raw).ok()?;
                    Event::End(
                        end.error
                            .as_ref()
                            .and_then(error_message)
                            .map(str::to_owned),
                    )
                }
                "configuration_update" | "additional_tools" | "thread_goal_updated" => return None,
                _ => {
                    let v: Value = serde_json::from_str(raw).ok()?;
                    if record.kind == "response_item" {
                        response(&v, span, search)?
                    } else {
                        event_msg(&v, span, search)?
                    }
                }
            }
        }
        _ => return None,
    };
    Some(Record {
        at: record.timestamp.and_then(millis),
        span,
        event,
    })
}

fn usage(v: &Value) -> Option<Usage> {
    let input = v["input_tokens"].as_u64()?;
    let cache_read = v["cached_input_tokens"]
        .as_u64()
        .unwrap_or_default()
        .min(input);
    let cache_write = v["cache_write_input_tokens"]
        .as_u64()
        .unwrap_or_default()
        .min(input - cache_read);
    Some(Usage {
        input: input - cache_read - cache_write,
        cache_read,
        cache_write,
        output: v["output_tokens"].as_u64().unwrap_or_default(),
        reasoning: v["reasoning_output_tokens"].as_u64().unwrap_or_default(),
    })
}

fn content(parts: &Value) -> String {
    if let Some(text) = parts.as_str() {
        return text.to_owned();
    }
    parts
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| part.as_str().or_else(|| part["text"].as_str()))
        .collect::<Vec<_>>()
        .join("\n")
}

fn context_tag(text: &str) -> Option<(&str, &str)> {
    let (header, body) = text.trim_start().strip_prefix('<')?.split_once('>')?;
    let tag = [
        "environment_context",
        "permissions instructions",
        "user_instructions",
        "INSTRUCTIONS",
        "ide_context",
        "recommended_plugins",
        "external_codex_apps_open_page",
        "in-app-browser-context",
        "codex_internal_context",
        "turn_aborted",
        "skill",
        "subagent_notification",
        "image",
    ]
    .into_iter()
    .find(|tag| {
        header
            .strip_prefix(tag)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    })?;
    Some((tag, body))
}

fn clean(mut text: &str) -> &str {
    while let Some((tag, body)) = context_tag(text)
        && let Some((_, rest)) = body.split_once(&format!("</{tag}>"))
    {
        text = rest.trim_start();
    }
    if let Some((context, request)) = text.split_once("## My request for Codex:")
        && (context.trim().is_empty()
            || context.contains("Context from my IDE")
            || context.contains("Files mentioned by the user")
            || context.contains("## Active file")
            || context.contains("# In app browser")
            || context.contains("# Selected text")
            || context.contains("## Selection"))
    {
        text = request.trim_start();
    }
    if let Some(answer) = text
        .trim()
        .strip_prefix("<send_user_message_question_reply>")
        .and_then(|s| s.strip_suffix("</send_user_message_question_reply>"))
    {
        return answer.trim();
    }
    if ["# AGENTS.md instructions", "# Context from my IDE:"]
        .iter()
        .any(|prefix| text.trim_start().starts_with(prefix))
    {
        return "";
    }
    text
}

fn prompt(v: &Value, span: Span, origin: Origin) -> Option<Event> {
    let text = if let Some(mut parts) = v["content"].as_array().map(Vec::as_slice) {
        let mut lines = Vec::new();
        while let Some((part, rest)) = parts.split_first() {
            parts = rest;
            let text = clean(string(part, "text"));
            // Image markers can surround a separate content part.
            if let [image, end, tail @ ..] = rest
                && image["type"] == "input_image"
                && string(end, "text").trim() == "</image>"
                && matches!(context_tag(text.trim_end()), Some(("image", "")))
            {
                parts = tail;
            } else if !text.trim().is_empty() {
                lines.push(text);
            }
        }
        lines.join("\n")
    } else {
        clean(string(v, "message")).to_owned()
    };
    let images = detail::images(v, span);
    if text.trim().is_empty() && images.is_empty() {
        return None;
    }
    Some(Event::Message(
        Body::Prompt(Prompt {
            text,
            images,
            author: Author::User,
        }),
        origin,
    ))
}

fn thinking(text: String, ms: Option<u64>, origin: Origin) -> Option<Event> {
    (!text.trim().is_empty()).then_some(Event::Message(Body::Thinking { text, ms }, origin))
}

fn reply(text: String, origin: Origin) -> Option<Event> {
    (!text.trim().is_empty()).then_some(Event::Message(Body::Reply { text }, origin))
}

fn notice(kind: NoticeKind, text: &str, expandable: bool) -> Event {
    Event::Notice(Notice {
        kind,
        text: one_line(text, 200),
        expandable,
    })
}

pub(crate) fn error_message(error: &Value) -> Option<&str> {
    error["message"]
        .as_str()
        .or_else(|| error.as_str())
        .filter(|text| !text.trim().is_empty())
}

fn response(v: &Value, span: Span, search: bool) -> Option<Event> {
    match string(v, "type") {
        "message" => match string(v, "role") {
            "user" => prompt(v, span, Origin::Response),
            "assistant" => reply(content(&v["content"]), Origin::Response),
            _ => None,
        },
        "agent_message" => {
            let text = content(&v["content"]);
            let body = text
                .split_once("\nPayload:\n")
                .map_or(text.as_str(), |(_, rest)| rest);
            if body.trim().is_empty() {
                return Some(Event::Encrypted(crate::mail::Address {
                    from: string(v, "author").into(),
                    to: string(v, "recipient").into(),
                    task: text.starts_with("Message Type: NEW_TASK"),
                }));
            }
            if text.starts_with("Message Type: FINAL_ANSWER") {
                return Some(notice(NoticeKind::Background, string(v, "author"), true));
            }
            Some(Event::Message(
                Body::Prompt(Prompt {
                    text: body.into(),
                    author: Author::Agent,
                    images: detail::images(v, span),
                }),
                Origin::Agent,
            ))
        }
        "function_call"
        | "custom_tool_call"
        | "local_shell_call"
        | "image_generation_call"
        | "tool_search_call" => Some(Event::Call(tools::call(v, search), None)),
        "web_search_call" => Some(Event::Call(tools::call(v, search), web_action(v))),
        "function_call_output"
        | "custom_tool_call_output"
        | "local_shell_call_output"
        | "tool_search_output" => Some(Event::Output(output::result(v, search))),
        _ => None,
    }
}

fn web_action(v: &Value) -> Option<Box<Value>> {
    v.get("action")
        .filter(|a| a.is_object())
        .cloned()
        .map(Box::new)
}

fn event_msg(v: &Value, span: Span, search: bool) -> Option<Event> {
    let ty = string(v, "type");
    let msg = string(v, "message");
    let ms = v["completed_at_ms"]
        .as_u64()
        .zip(v["started_at_ms"].as_u64())
        .map(|(end, start)| end.saturating_sub(start));
    let complete = |item: &Value| {
        let call = tools::completed(item, ms, search)?;
        let action = if call.kind == ToolKind::Web {
            web_action(item)
        } else {
            None
        };
        Some(Event::Complete(call, action))
    };
    match ty {
        "item_completed" => {
            let a = &v["item"];
            match string(a, "type") {
                "UserMessage" => prompt(a, span, Origin::Projected),
                "AgentMessage" => reply(content(&a["content"]), Origin::Projected),
                "Reasoning" => thinking(content(&a["summary_text"]), ms, Origin::Projected),
                "SubAgentActivity" if a["kind"] != "completed" => Some(Event::Link {
                    call: string(a, "id").into(),
                    child: string(a, "agent_thread_id").into(),
                    path: string(a, "agent_path").into(),
                }),
                "CollabAgentToolCall" => Some(Event::Link {
                    call: string(a, "id").into(),
                    child: a["receiver_thread_ids"][0]
                        .as_str()
                        .unwrap_or_default()
                        .into(),
                    path: String::new(),
                }),
                _ => complete(a),
            }
        }
        "user_message" => prompt(v, span, Origin::Legacy),
        "agent_message" => reply(msg.into(), Origin::Legacy),
        "agent_reasoning" => thinking(string(v, "text").to_owned(), None, Origin::Legacy),
        "thread_settings_applied" => {
            let settings = v["thread_settings"].as_object()?;
            Some(Event::Tier(match settings.get("service_tier") {
                None | Some(Value::Null) => Tier::Standard,
                Some(tier) if tier == "default" => Tier::Standard,
                Some(tier) if tier == "priority" || tier == "fast" => Tier::Fast,
                Some(_) => Tier::Unknown,
            }))
        }
        "token_count" => Some(Event::Usage {
            total: usage(&v["info"]["total_token_usage"])?,
            last: usage(&v["info"]["last_token_usage"]),
            thread: false,
            model: None,
        }),
        "thread_rolled_back" => Some(Event::Rollback(v["num_turns"].as_u64()? as usize)),
        "turn_aborted" => Some(notice(NoticeKind::Interrupted, string(v, "reason"), false)),
        "error" => Some(Event::Error(msg.to_owned())),
        "context_compacted" => Some(notice(NoticeKind::Compaction, "", false)),
        "model_changed" | "model_reroute" => Some(Event::Model(
            v.get("to_model")
                .unwrap_or(&v["model"])
                .as_str()?
                .to_owned(),
        )),
        "collab_agent_spawn_end"
        | "collab_agent_interaction_end"
        | "collab_waiting_end"
        | "collab_close_end" => Some(Event::Link {
            call: string(v, "call_id").into(),
            child: v["new_thread_id"]
                .as_str()
                .or_else(|| v["receiver_thread_id"].as_str())
                .or_else(|| v["statuses"].as_object()?.keys().next().map(String::as_str))
                .unwrap_or_default()
                .into(),
            path: String::new(),
        }),
        _ => complete(v),
    }
}

pub(crate) fn summary(raw: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Compact<'a> {
        message: Option<String>,
        #[serde(borrow)]
        replacement_history: Option<Vec<&'a RawValue>>,
    }
    let c: Compact = serde_json::from_str(raw).ok()?;
    if let Some(text) = c.message.filter(|s| !s.trim().is_empty()) {
        return Some(text);
    }
    let last = c.replacement_history?.into_iter().next_back()?;
    #[derive(Deserialize)]
    struct Last<'a> {
        role: Option<&'a str>,
        content: Option<Value>,
    }
    let record: Last = serde_json::from_str(last.get()).ok()?;
    if record.role != Some("user") {
        return None;
    }
    let text = content(&record.content?);
    (!text.trim().is_empty()).then_some(text)
}
