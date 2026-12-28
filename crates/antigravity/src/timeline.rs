//! Turns an Antigravity transcript (`transcript_full.jsonl`,
//! `transcript.jsonl`, or the SQLite `steps` table fallback) into a
//! `Transcript`.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::Component;
use std::path::Path;
use std::path::PathBuf;

use hh_core::text::SEARCH_LIMIT;
use hh_core::text::clip;
use hh_core::text::millis;
use hh_core::text::one_line;
use hh_core::*;
use serde::Deserialize;
use serde_json::Value;

use crate::db;
use crate::prompt;
use crate::tools;

/// One line in `transcript_full.jsonl` or `transcript.jsonl`.
#[derive(Deserialize)]
pub struct StepLine {
    pub step_index: u64,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub thinking: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub exit_code: Option<i64>,
    #[serde(default)]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    pub cache_read_tokens: Option<u64>,
    #[serde(default)]
    pub output_tokens: Option<u64>,
    #[serde(default)]
    pub tool_calls: Option<Vec<RawToolCall>>,
    #[serde(default)]
    pub media: Option<Vec<MediaRef>>,
}

#[derive(Deserialize)]
pub struct RawToolCall {
    pub name: String,
    #[serde(default)]
    pub args: Option<Value>,
}

#[derive(Deserialize)]
pub struct MediaRef {
    #[serde(default)]
    pub uri: String,
    #[serde(default)]
    pub mime_type: String,
}

pub fn load(home: &Path, source: &Source, options: LoadOptions) -> Result<Transcript> {
    let db_path = home.join("conversations").join(format!("{}.db", source.id));
    if source.path.extension() == Some(OsStr::new("db")) {
        let Some((_temp, db)) = db::open_conversation(&db_path)? else {
            anyhow::bail!("missing {}", db_path.display());
        };
        let enrichment = db::read_enrichment_from(&db);
        let steps = db::read_db_steps_from(&db)?;
        return Ok(fold_db(source, steps, enrichment, options));
    }
    let enrichment = match db::open_conversation(&db_path) {
        Ok(Some((_temp, db))) => db::read_enrichment_from(&db),
        Ok(None) => db::DbEnrichment::default(),
        Err(_) => db::open_immutable(&db_path)
            .map(|db| db::read_enrichment_from(&db))
            .unwrap_or_default(),
    };
    let steps = jsonl::scan(&source.path, |span, line| {
        let step: StepLine = serde_json::from_slice(line).ok()?;
        Some((span, step))
    })?;
    Ok(fold_jsonl(home, source, steps, enrichment, options))
}

fn fold_jsonl(
    home: &Path,
    source: &Source,
    steps: Vec<(Span, StepLine)>,
    enrichment: db::DbEnrichment,
    options: LoadOptions,
) -> Transcript {
    let mut head = Head {
        cwd: enrichment.meta.cwd,
        client: enrichment.meta.client,
        started_at: enrichment.meta.started_at,
        ..Head::default()
    };
    let mut spending = Spending::default();
    let has_db_usage = !enrichment.requests.is_empty();
    for request in enrichment.requests {
        spending.add(request);
    }

    // Account for JSONL fallback tokens in a separate pass over every step so
    // interleaved checkpoints between tool calls are never skipped, and steps
    // already present in the database (including `gen_metadata`) are not
    // counted twice.
    let mut fallback_model = String::new();
    for (_, step) in &steps {
        if step.kind == "PLANNER_RESPONSE"
            && let Some(model) = step
                .model
                .as_deref()
                .map(str::trim)
                .filter(|m| !m.is_empty())
        {
            fallback_model = model.to_owned();
        }
        let need_fallback = !has_db_usage
            || (!enrichment.db_steps.is_empty() && !enrichment.db_steps.contains(&step.step_index));
        if matches!(step.kind.as_str(), "PLANNER_RESPONSE" | "CHECKPOINT") && need_fallback {
            let usage = Usage {
                input: step.input_tokens.unwrap_or_default(),
                cache_read: step.cache_read_tokens.unwrap_or_default(),
                cache_write: 0,
                output: step.output_tokens.unwrap_or_default(),
                reasoning: 0,
            };
            if usage != Usage::default() {
                let model = step
                    .model
                    .as_deref()
                    .map(db::rate_model)
                    .unwrap_or_else(|| db::rate_model(&fallback_model));
                spending.add(Request {
                    model,
                    fast: false,
                    usage,
                    hour_write: 0,
                });
            }
        }
    }

    let mut items = Vec::new();
    let is_agent = source.agent.is_some();
    let is_compact = source.path.file_name() == Some(OsStr::new("transcript.jsonl"));
    let mut last_model = String::new();
    let mut i = 0;

    while i < steps.len() {
        let (span, step) = &steps[i];
        let at = step.created_at.as_deref().and_then(millis);
        if at.is_some() {
            head.updated_at = head.updated_at.max(at);
        }

        match step.kind.as_str() {
            "USER_INPUT" => {
                let text = step
                    .content
                    .as_deref()
                    .map(prompt::clean_user)
                    .unwrap_or_default();
                let images = media_refs(home, &source.id, *span, step.media.as_deref());
                if !text.is_empty() || !images.is_empty() {
                    items.push(Item {
                        at,
                        spans: vec![*span],
                        superseded: false,
                        body: Body::Prompt(Prompt {
                            text,
                            images,
                            author: if is_agent {
                                Author::Agent
                            } else {
                                Author::User
                            },
                        }),
                    });
                }
            }
            "SYSTEM_MESSAGE" => {
                if let Some(content) = step.content.as_deref() {
                    match prompt::classify_system(content, is_agent) {
                        prompt::SystemKind::AgentPrompt(text) => {
                            items.push(Item {
                                at,
                                spans: vec![*span],
                                superseded: false,
                                body: Body::Prompt(Prompt {
                                    text,
                                    images: Vec::new(),
                                    author: Author::Agent,
                                }),
                            });
                        }
                        prompt::SystemKind::Background { summary, .. } => {
                            items.push(Item {
                                at,
                                spans: vec![*span],
                                superseded: false,
                                body: Body::Notice(Notice {
                                    kind: NoticeKind::Background,
                                    text: summary,
                                    expandable: true,
                                }),
                            });
                        }
                        prompt::SystemKind::Ignore => {}
                    }
                }
            }
            "CHECKPOINT" => {
                let expandable = step
                    .content
                    .as_deref()
                    .is_some_and(|c| !c.trim().is_empty());
                items.push(Item {
                    at,
                    spans: vec![*span],
                    superseded: false,
                    body: Body::Notice(Notice {
                        kind: NoticeKind::Compaction,
                        text: String::new(),
                        expandable,
                    }),
                });
            }
            "ERROR_MESSAGE" => {
                let msg = step
                    .error
                    .as_deref()
                    .or(step.content.as_deref())
                    .unwrap_or_default()
                    .trim();
                if !msg.is_empty() {
                    items.push(Item {
                        at,
                        spans: vec![*span],
                        superseded: false,
                        body: Body::Notice(Notice {
                            kind: NoticeKind::Error,
                            text: one_line(msg, 300),
                            expandable: msg.len() > 300 || msg.contains('\n'),
                        }),
                    });
                }
            }
            "PLANNER_RESPONSE" => {
                if let Some(model) = step
                    .model
                    .as_deref()
                    .map(str::trim)
                    .filter(|m| !m.is_empty())
                {
                    if head.models.is_empty() {
                        head.models.push(model.to_owned());
                    } else if last_model != model {
                        items.push(Item {
                            at,
                            spans: vec![*span],
                            superseded: false,
                            body: Body::Notice(Notice {
                                kind: NoticeKind::Setting,
                                text: model.to_owned(),
                                expandable: false,
                            }),
                        });
                        if !head.models.iter().any(|m| m == model) {
                            head.models.push(model.to_owned());
                        }
                    }
                    last_model = model.to_owned();
                }
                if let Some(thinking) = step.thinking.as_deref().filter(|t| !t.trim().is_empty()) {
                    items.push(Item {
                        at,
                        spans: vec![*span],
                        superseded: false,
                        body: Body::Thinking {
                            text: thinking.trim().to_owned(),
                            ms: enrichment.thinking_ms.get(&step.step_index).copied(),
                        },
                    });
                }
                if let Some(reply) = step.content.as_deref().filter(|c| !c.trim().is_empty()) {
                    items.push(Item {
                        at,
                        spans: vec![*span],
                        superseded: false,
                        body: Body::Reply {
                            text: reply.to_owned(),
                        },
                    });
                }
                if let Some(err) = step.error.as_deref().filter(|e| !e.trim().is_empty()) {
                    items.push(Item {
                        at,
                        spans: vec![*span],
                        superseded: false,
                        body: Body::Notice(Notice {
                            kind: NoticeKind::Error,
                            text: one_line(err, 300),
                            expandable: err.len() > 300 || err.contains('\n'),
                        }),
                    });
                }
                let calls = step.tool_calls.as_deref().unwrap_or_default();
                if !calls.is_empty() {
                    // Pair calls 1-to-1 with following tool-result steps,
                    // deferring interleaved checkpoints and background system
                    // notices without losing them.
                    let mut paired: Vec<Option<usize>> = vec![None; calls.len()];
                    let mut skipped_indices = Vec::new();
                    let mut cursor = i + 1;
                    let mut found = 0;
                    while cursor < steps.len() && found < calls.len() {
                        let cand = &steps[cursor].1;
                        if cand.kind == "CHECKPOINT" {
                            skipped_indices.push(cursor);
                            cursor += 1;
                            continue;
                        }
                        if cand.kind == "SYSTEM_MESSAGE" {
                            let is_agent_prompt = cand.content.as_deref().is_some_and(|c| {
                                matches!(
                                    prompt::classify_system(c, is_agent),
                                    prompt::SystemKind::AgentPrompt(_)
                                )
                            });
                            if is_agent_prompt {
                                break;
                            }
                            skipped_indices.push(cursor);
                            cursor += 1;
                            continue;
                        }
                        if is_turn_boundary(&cand.kind) {
                            break;
                        }
                        paired[found] = Some(cursor);
                        found += 1;
                        cursor += 1;
                    }
                    for (call_idx, raw_call) in calls.iter().enumerate() {
                        let args = tools::decode_args(raw_call.args.as_ref(), is_compact);
                        let call_id = format!("{}:{call_idx}", step.step_index);
                        let mut call = tools::call(&call_id, &raw_call.name, &args);
                        let mut spans = vec![*span];
                        let mut search = options.tool_text.then(|| search_text(&args));

                        if let Some(res_i) = paired[call_idx] {
                            let (res_span, res) = &steps[res_i];
                            spans.push(*res_span);
                            let res_at = res.created_at.as_deref().and_then(millis);
                            if res_at.is_some() {
                                head.updated_at = head.updated_at.max(res_at);
                            }
                            let (body, header_ms) = res
                                .content
                                .as_deref()
                                .map(prompt::strip_step_timestamps)
                                .unwrap_or(("", None));
                            call.status = tool_status(
                                res.status.as_deref(),
                                res.exit_code,
                                res.error.as_deref(),
                            );
                            call.ms = header_ms.or_else(|| {
                                at.zip(res_at)
                                    .map(|(start, end)| (end - start).max(0) as u64)
                            });
                            if call.status != ToolStatus::Ok {
                                call.delta = None;
                            }
                            if call.child.is_none() {
                                call.child = tools::result_child(&raw_call.name, body);
                            }
                            if let Some(text) = &mut search {
                                let out = res.error.as_deref().unwrap_or(body);
                                text.push_str(clip(out, SEARCH_LIMIT));
                            }
                        } else {
                            call.status = ToolStatus::Pending;
                            call.delta = None;
                        }
                        call.text = search;
                        items.push(Item {
                            at,
                            spans,
                            superseded: false,
                            body: Body::Tool(call),
                        });
                    }
                    // Emit any interleaved checkpoints or system notices that
                    // appeared between tool results.
                    for skip_i in skipped_indices {
                        let (skip_span, skip) = &steps[skip_i];
                        let skip_at = skip.created_at.as_deref().and_then(millis);
                        if skip_at.is_some() {
                            head.updated_at = head.updated_at.max(skip_at);
                        }
                        match skip.kind.as_str() {
                            "CHECKPOINT" => items.push(Item {
                                at: skip_at,
                                spans: vec![*skip_span],
                                superseded: false,
                                body: Body::Notice(Notice {
                                    kind: NoticeKind::Compaction,
                                    text: String::new(),
                                    expandable: skip
                                        .content
                                        .as_deref()
                                        .is_some_and(|c| !c.trim().is_empty()),
                                }),
                            }),
                            "SYSTEM_MESSAGE" => {
                                if let Some(content) = skip.content.as_deref()
                                    && let prompt::SystemKind::Background { summary, .. } =
                                        prompt::classify_system(content, is_agent)
                                {
                                    items.push(Item {
                                        at: skip_at,
                                        spans: vec![*skip_span],
                                        superseded: false,
                                        body: Body::Notice(Notice {
                                            kind: NoticeKind::Background,
                                            text: summary,
                                            expandable: true,
                                        }),
                                    });
                                }
                            }
                            _ => {}
                        }
                    }
                    i = cursor;
                    continue;
                } else if is_canceled(step.status.as_deref()) {
                    items.push(Item {
                        at,
                        spans: vec![*span],
                        superseded: false,
                        body: Body::Notice(Notice {
                            kind: NoticeKind::Interrupted,
                            text: String::new(),
                            expandable: false,
                        }),
                    });
                }
            }
            _ => {
                if step
                    .status
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case("ERROR"))
                {
                    let msg = step
                        .error
                        .as_deref()
                        .or(step.content.as_deref())
                        .unwrap_or_default()
                        .trim();
                    if !msg.is_empty() {
                        items.push(Item {
                            at,
                            spans: vec![*span],
                            superseded: false,
                            body: Body::Notice(Notice {
                                kind: NoticeKind::Error,
                                text: one_line(msg, 300),
                                expandable: msg.len() > 300 || msg.contains('\n'),
                            }),
                        });
                    }
                }
            }
        }
        i += 1;
    }

    head.usage = spending.total();
    fill_models_from_spending(&mut head.models, &spending);
    if head.started_at.is_none() {
        head.started_at = items.iter().find_map(|item| item.at);
    }
    Transcript {
        head,
        spending,
        items,
    }
}

/// Fallback timeline builder when only `conversations/<id>.db` exists (no
/// JSONL).
fn fold_db(
    source: &Source,
    steps: Vec<db::DbStep>,
    enrichment: db::DbEnrichment,
    options: LoadOptions,
) -> Transcript {
    let mut head = Head {
        cwd: enrichment.meta.cwd,
        client: enrichment.meta.client,
        started_at: enrichment.meta.started_at,
        ..Head::default()
    };
    let mut spending = Spending::default();
    for request in enrichment.requests {
        spending.add(request);
    }
    let mut items = Vec::new();
    let is_agent = source.agent.is_some();
    let mut last_model = String::new();
    let mut i = 0;

    while i < steps.len() {
        let step = &steps[i];
        let span = Span {
            offset: step.idx,
            len: 0,
        };
        if step.at.is_some() {
            head.updated_at = head.updated_at.max(step.at);
        }
        match step.step_type {
            db::STEP_USER_INPUT => {
                let text = step
                    .content
                    .as_deref()
                    .map(prompt::clean_user)
                    .unwrap_or_default();
                if !text.is_empty() {
                    items.push(Item {
                        at: step.at,
                        spans: vec![span],
                        superseded: false,
                        body: Body::Prompt(Prompt {
                            text,
                            images: Vec::new(),
                            author: if is_agent {
                                Author::Agent
                            } else {
                                Author::User
                            },
                        }),
                    });
                }
            }
            db::STEP_SYSTEM_MESSAGE => {
                if let Some(content) = step.content.as_deref() {
                    match prompt::classify_system(content, is_agent) {
                        prompt::SystemKind::AgentPrompt(text) => items.push(Item {
                            at: step.at,
                            spans: vec![span],
                            superseded: false,
                            body: Body::Prompt(Prompt {
                                text,
                                images: Vec::new(),
                                author: Author::Agent,
                            }),
                        }),
                        prompt::SystemKind::Background { summary, .. } => items.push(Item {
                            at: step.at,
                            spans: vec![span],
                            superseded: false,
                            body: Body::Notice(Notice {
                                kind: NoticeKind::Background,
                                text: summary,
                                expandable: true,
                            }),
                        }),
                        prompt::SystemKind::Ignore => {}
                    }
                }
            }
            db::STEP_CHECKPOINT => {
                items.push(Item {
                    at: step.at,
                    spans: vec![span],
                    superseded: false,
                    body: Body::Notice(Notice {
                        kind: NoticeKind::Compaction,
                        text: String::new(),
                        expandable: step
                            .content
                            .as_deref()
                            .is_some_and(|c| !c.trim().is_empty()),
                    }),
                });
            }
            db::STEP_ERROR_MESSAGE => {
                if let Some(err) = step.error.as_deref().filter(|e| !e.trim().is_empty()) {
                    items.push(Item {
                        at: step.at,
                        spans: vec![span],
                        superseded: false,
                        body: Body::Notice(Notice {
                            kind: NoticeKind::Error,
                            text: one_line(err, 300),
                            expandable: err.len() > 300 || err.contains('\n'),
                        }),
                    });
                }
            }
            db::STEP_PLANNER_RESPONSE => {
                if let Some(model) = step.model.as_deref().filter(|m| !m.is_empty()) {
                    if head.models.is_empty() {
                        head.models.push(model.to_owned());
                    } else if last_model != model {
                        items.push(Item {
                            at: step.at,
                            spans: vec![span],
                            superseded: false,
                            body: Body::Notice(Notice {
                                kind: NoticeKind::Setting,
                                text: model.to_owned(),
                                expandable: false,
                            }),
                        });
                        if !head.models.iter().any(|m| m == model) {
                            head.models.push(model.to_owned());
                        }
                    }
                    last_model = model.to_owned();
                }
                if let Some(thinking) = step.thinking.as_deref().filter(|t| !t.trim().is_empty()) {
                    items.push(Item {
                        at: step.at,
                        spans: vec![span],
                        superseded: false,
                        body: Body::Thinking {
                            text: thinking.trim().to_owned(),
                            ms: step.thinking_ms,
                        },
                    });
                }
                if let Some(reply) = step.content.as_deref().filter(|c| !c.trim().is_empty()) {
                    items.push(Item {
                        at: step.at,
                        spans: vec![span],
                        superseded: false,
                        body: Body::Reply {
                            text: reply.to_owned(),
                        },
                    });
                }
                if !step.tool_calls.is_empty() {
                    let mut cursor = i + 1;
                    let mut paired: HashMap<usize, usize> = HashMap::new();
                    let mut skipped_indices = Vec::new();
                    let mut found = 0;
                    while cursor < steps.len() && found < step.tool_calls.len() {
                        let cand = &steps[cursor];
                        if cand.step_type == db::STEP_CHECKPOINT {
                            skipped_indices.push(cursor);
                            cursor += 1;
                            continue;
                        }
                        if cand.step_type == db::STEP_SYSTEM_MESSAGE {
                            let is_agent_prompt = cand.content.as_deref().is_some_and(|c| {
                                matches!(
                                    prompt::classify_system(c, is_agent),
                                    prompt::SystemKind::AgentPrompt(_)
                                )
                            });
                            if is_agent_prompt {
                                break;
                            }
                            skipped_indices.push(cursor);
                            cursor += 1;
                            continue;
                        }
                        if matches!(
                            cand.step_type,
                            db::STEP_USER_INPUT
                                | db::STEP_PLANNER_RESPONSE
                                | db::STEP_ERROR_MESSAGE
                        ) {
                            break;
                        }
                        paired.insert(found, cursor);
                        found += 1;
                        cursor += 1;
                    }
                    for (call_idx, raw) in step.tool_calls.iter().enumerate() {
                        let args = tools::decode_args(Some(&raw.args), false);
                        let mut call =
                            tools::call(&format!("{}:{call_idx}", step.idx), &raw.name, &args);
                        let mut spans = vec![span];
                        let mut search = options.tool_text.then(|| search_text(&args));
                        if let Some(&res_i) = paired.get(&call_idx) {
                            let res = &steps[res_i];
                            if res.at.is_some() {
                                head.updated_at = head.updated_at.max(res.at);
                            }
                            spans.push(Span {
                                offset: res.idx,
                                len: 0,
                            });
                            call.status = db_tool_status(res.status);
                            if call.status != ToolStatus::Ok {
                                call.delta = None;
                            }
                            if let Some(body) = res.content.as_deref() {
                                if call.child.is_none() {
                                    call.child = tools::result_child(&raw.name, body);
                                }
                                if let Some(text) = &mut search {
                                    text.push_str(clip(body, SEARCH_LIMIT));
                                }
                            }
                        } else {
                            call.status = ToolStatus::Pending;
                            call.delta = None;
                        }
                        call.text = search;
                        items.push(Item {
                            at: step.at,
                            spans,
                            superseded: false,
                            body: Body::Tool(call),
                        });
                    }
                    for skip_i in skipped_indices {
                        let skip = &steps[skip_i];
                        if skip.at.is_some() {
                            head.updated_at = head.updated_at.max(skip.at);
                        }
                        let skip_span = Span {
                            offset: skip.idx,
                            len: 0,
                        };
                        match skip.step_type {
                            db::STEP_CHECKPOINT => items.push(Item {
                                at: skip.at,
                                spans: vec![skip_span],
                                superseded: false,
                                body: Body::Notice(Notice {
                                    kind: NoticeKind::Compaction,
                                    text: String::new(),
                                    expandable: skip
                                        .content
                                        .as_deref()
                                        .is_some_and(|c| !c.trim().is_empty()),
                                }),
                            }),
                            db::STEP_SYSTEM_MESSAGE => {
                                if let Some(content) = skip.content.as_deref()
                                    && let prompt::SystemKind::Background { summary, .. } =
                                        prompt::classify_system(content, is_agent)
                                {
                                    items.push(Item {
                                        at: skip.at,
                                        spans: vec![skip_span],
                                        superseded: false,
                                        body: Body::Notice(Notice {
                                            kind: NoticeKind::Background,
                                            text: summary,
                                            expandable: true,
                                        }),
                                    });
                                }
                            }
                            _ => {}
                        }
                    }
                    i = cursor;
                    continue;
                } else if step.status == 6 {
                    items.push(Item {
                        at: step.at,
                        spans: vec![span],
                        superseded: false,
                        body: Body::Notice(Notice {
                            kind: NoticeKind::Interrupted,
                            text: String::new(),
                            expandable: false,
                        }),
                    });
                }
            }
            _ => {}
        }
        i += 1;
    }

    head.usage = spending.total();
    fill_models_from_spending(&mut head.models, &spending);
    if head.started_at.is_none() {
        head.started_at = items.iter().find_map(|item| item.at);
    }
    Transcript {
        head,
        spending,
        items,
    }
}

fn fill_models_from_spending(models: &mut Vec<String>, spending: &Spending) {
    if !models.is_empty() {
        return;
    }
    for share in spending.shares() {
        let model = share.sum.model.as_str();
        if !model.is_empty() && !models.iter().any(|m| m == model) {
            models.push(model.to_owned());
        }
    }
}

fn is_turn_boundary(kind: &str) -> bool {
    matches!(
        kind,
        "PLANNER_RESPONSE" | "USER_INPUT" | "SYSTEM_MESSAGE" | "ERROR_MESSAGE"
    )
}

fn is_canceled(status: Option<&str>) -> bool {
    status
        .is_some_and(|s| s.eq_ignore_ascii_case("CANCELED") || s.eq_ignore_ascii_case("CANCELLED"))
}

fn tool_status(status: Option<&str>, exit_code: Option<i64>, error: Option<&str>) -> ToolStatus {
    let status = status.unwrap_or_default();
    if status.eq_ignore_ascii_case("CANCELED")
        || status.eq_ignore_ascii_case("CANCELLED")
        || status.eq_ignore_ascii_case("DENIED")
    {
        return ToolStatus::Denied;
    }
    if status.eq_ignore_ascii_case("ERROR")
        || status.eq_ignore_ascii_case("FAILED")
        || error.is_some_and(|e| !e.trim().is_empty())
        || exit_code.is_some_and(|code| code != 0)
    {
        return ToolStatus::Error;
    }
    if status.eq_ignore_ascii_case("PENDING") || status.eq_ignore_ascii_case("IN_PROGRESS") {
        return ToolStatus::Pending;
    }
    // Note: backgrounded `run_command` steps stay `RUNNING` in the transcript
    // after returning their task id; treat them as completed (`Ok`).
    ToolStatus::Ok
}

fn db_tool_status(status: i64) -> ToolStatus {
    match status {
        1 => ToolStatus::Pending,
        6 => ToolStatus::Denied,
        7 => ToolStatus::Error,
        _ => ToolStatus::Ok,
    }
}

/// Build `BlobRef`s for media items attached to a transcript line.
pub fn media_refs(
    home: &Path,
    thread_id: &str,
    span: Span,
    media: Option<&[MediaRef]>,
) -> Vec<BlobRef> {
    let Some(media) = media else {
        return Vec::new();
    };
    media
        .iter()
        .enumerate()
        .filter(|(_, item)| item.mime_type.starts_with("image/"))
        .map(|(index, item)| {
            let size = resolve_brain_file(home, thread_id, &item.uri)
                .and_then(|path| hh_core::blob::file_pixel_size(&path));
            BlobRef {
                span,
                index: index as u32,
                media_type: item.mime_type.clone(),
                size,
            }
        })
        .collect()
}

/// Resolve a recorded file path or `file://` URI strictly inside
/// `home/brain/<thread_id>/`, refusing symlinks and path traversal so unpacked
/// packs from another machine work safely.
pub fn resolve_brain_file(home: &Path, thread_id: &str, recorded: &str) -> Option<PathBuf> {
    let raw = db::file_uri_to_path(recorded).unwrap_or_else(|| recorded.trim().to_owned());
    let parts: Vec<&str> = raw.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    // Locate the last `brain/<thread_id>` anchor in the recorded path.
    let anchor = parts
        .windows(2)
        .rposition(|pair| pair[0] == "brain" && pair[1] == thread_id)?;
    let inside = &parts[anchor + 2..];
    if inside.is_empty() {
        return None;
    }
    let is_plain = |part: &&str| {
        let mut comps = Path::new(part).components();
        matches!(comps.next(), Some(Component::Normal(_)))
            && comps.next().is_none()
            && !part.contains(':')
    };
    if !inside.iter().all(is_plain) {
        return None;
    }
    let mut path = home.join("brain").join(thread_id);
    if std::fs::symlink_metadata(&path).ok()?.is_symlink() {
        return None;
    }
    for segment in inside {
        path.push(segment);
        let meta = std::fs::symlink_metadata(&path).ok()?;
        if meta.is_symlink() {
            return None;
        }
    }
    path.is_file().then_some(path)
}

fn search_text(input: &tools::Input) -> String {
    fn collect(value: &Value, out: &mut String) {
        match value {
            Value::String(text) => {
                out.push_str(text);
                out.push('\n');
            }
            Value::Array(items) => items.iter().for_each(|v| collect(v, out)),
            Value::Object(map) => map.values().for_each(|v| collect(v, out)),
            _ => {}
        }
    }
    let mut out = String::new();
    input.values().for_each(|value| collect(value, &mut out));
    out.truncate(clip(&out, SEARCH_LIMIT).len());
    out
}
