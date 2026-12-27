//! Turns the lines of a thread file into a transcript.
//!
//! Lines are decoded in parallel into `Entry` values, which are then folded in
//! file order.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::hash::DefaultHasher;
use std::hash::Hash;
use std::hash::Hasher;

use hh_core::text::SEARCH_LIMIT;
use hh_core::text::clip;
use hh_core::text::millis;
use hh_core::*;
use serde_json::value::RawValue;

use crate::discover::agent_id;
use crate::discover::agents_by_call;
use crate::prompt::Input;
use crate::prompt::{self};
use crate::record::Fork;
use crate::record::Line;
use crate::record::Part;
use crate::record::QueuedCommand;
use crate::record::Text;
use crate::record::image_refs;
use crate::record::parts;
use crate::record::text;
use crate::tools::ToolOutcome;
use crate::tools::{self};

/// Record types that hold requests and bookkeeping, recognized without parsing
/// the line. They make up more than a third of a typical file and have no
/// `uuid`.
const SKIPPED: [&[u8]; 8] = [
    b"api-request",
    b"call-started",
    b"queue-operation",
    b"last-prompt",
    b"session-owner",
    b"atis-latch",
    b"file-history",
    b"cost-state",
];

pub fn load(source: &Source, options: LoadOptions) -> Result<Transcript> {
    let context = Context { source, options };
    let records = jsonl::scan(&source.path, |span, line| context.decode(span, line))?;
    let mut timeline = Timeline::default();
    for record in records {
        timeline.push(record);
    }
    Ok(timeline.finish(source))
}

struct Record {
    span: Span,
    at: Option<Millis>,
    id: Option<u64>,
    parent: Option<u64>,
    entries: Vec<Entry>,
}

enum Entry {
    ForkedFrom(String),
    /// Title and whether the user or host set it.
    Title(String, bool),
    Origin {
        cwd: Option<String>,
        branch: Option<String>,
        version: Option<String>,
        client: Option<String>,
    },
    Request {
        message: u64,
        request: Request,
    },
    Model(String),
    Say(Body),
    Outcome(Box<Outcome>),
    /// Text that Claude Code added for a tool call, such as the content of a
    /// skill.
    Companion {
        call_id: String,
    },
    CommandOutput,
    CompactionSummary,
    Retry(String),
}

struct Outcome {
    call_id: String,
    status: ToolStatus,
    delta: Option<Delta>,
    agent: Option<String>,
    text: Option<String>,
}

struct Context<'a> {
    source: &'a Source,
    options: LoadOptions,
}

impl Context<'_> {
    fn decode(&self, span: Span, bytes: &[u8]) -> Option<Record> {
        if let Some(kind) = bytes.strip_prefix(b"{\"type\":\"")
            && SKIPPED.iter().any(|skipped| kind.starts_with(skipped))
        {
            return None;
        }
        let line: Line = serde_json::from_slice(bytes).ok()?;
        let mut entries = match line.kind {
            _ if line.is_sidechain && self.source.agent.is_none() => Vec::new(),
            "user" => self.user(span, &line),
            "assistant" => self.assistant(&line),
            "attachment" => self.attachment(span, &line),
            "system" => system(&line),
            "custom-title" => vec![Entry::Title(line.custom_title?, true)],
            "ai-title" => vec![Entry::Title(line.ai_title?, false)],
            _ => Vec::new(),
        };
        if let Some(raw) = line.forked_from
            && self.source.agent.is_none()
            && !line.is_sidechain
            && matches!(line.kind, "user" | "assistant" | "system" | "attachment")
            && let Ok(fork) = serde_json::from_str::<Fork>(raw.get())
            && !fork.session_id.is_empty()
            && fork.session_id != self.source.id
        {
            entries.push(Entry::ForkedFrom(fork.session_id.into()));
        }
        let id = line.uuid.map(hash);
        if entries.is_empty() && id.is_none() {
            return None;
        }
        Some(Record {
            span,
            at: line.timestamp.and_then(millis),
            id,
            parent: line.parent_uuid.or(line.logical_parent_uuid).map(hash),
            entries,
        })
    }

    fn user(&self, span: Span, line: &Line) -> Vec<Entry> {
        let Some(message) = &line.message else {
            return Vec::new();
        };
        if line.is_compact_summary {
            return vec![Entry::CompactionSummary];
        }
        let mut entries = Vec::new();
        let mut said = String::new();
        let mut has_image = false;
        for part in parts(message.content) {
            match part {
                Part::ToolResult {
                    call_id,
                    content,
                    is_error,
                } => {
                    entries.push(Entry::Outcome(Box::new(
                        self.outcome(line, call_id, content, is_error),
                    )));
                }
                Part::Text(text) => {
                    if !said.is_empty() {
                        said.push_str("\n\n");
                    }
                    said.push_str(&text);
                }
                Part::Image(_) => has_image = true,
                _ => {}
            }
        }
        if said.is_empty() && !has_image {
            return entries;
        }
        let author = line.origin.as_ref().and_then(|origin| origin.kind);
        if line.is_meta && !matches!(author, Some("coordinator" | "task-notification")) {
            entries.extend(
                line.source_tool_use_id
                    .map(|id| Entry::Companion { call_id: id.into() }),
            );
            return entries;
        }
        entries.push(Entry::Origin {
            cwd: line.cwd.clone(),
            branch: line.git_branch.clone(),
            version: line.version.map(Into::into),
            client: line.entrypoint.map(Into::into),
        });
        let images = if has_image {
            image_refs(span, message.content, None)
        } else {
            Vec::new()
        };
        entries.extend(self.input(&said, images));
        entries
    }

    /// A message to the model that did not come from a tool.
    fn input(&self, text: &str, images: Vec<BlobRef>) -> Option<Entry> {
        let author = if self.source.agent.is_some() {
            Author::Agent
        } else {
            Author::User
        };
        let notice = |kind, text, expandable| {
            Body::Notice(Notice {
                kind,
                text,
                expandable,
            })
        };
        Some(Entry::Say(match prompt::classify(text) {
            Input::Prompt(text) => Body::Prompt(Prompt {
                text,
                images,
                author,
            }),
            Input::Empty if !images.is_empty() => Body::Prompt(Prompt {
                text: String::new(),
                images,
                author,
            }),
            Input::Empty => return None,
            Input::Command(command) => notice(NoticeKind::Command, command, false),
            Input::CommandOutput => return Some(Entry::CommandOutput),
            Input::Background(summary) => notice(NoticeKind::Background, summary, true),
            Input::Interrupted => notice(NoticeKind::Interrupted, String::new(), false),
        }))
    }

    fn outcome(
        &self,
        line: &Line,
        call_id: &str,
        content: Option<&RawValue>,
        is_error: bool,
    ) -> Outcome {
        let details = line
            .tool_use_result
            .filter(|raw| raw.get().starts_with('{'));
        let details: ToolOutcome = details
            .and_then(|raw| serde_json::from_str(raw.get()).ok())
            .unwrap_or_default();
        let denied = line.tool_denial_kind.is_some()
            || is_error
                && content
                    .is_some_and(|raw| raw.get().contains("The user doesn't want to proceed"));
        let status = match (denied, is_error) {
            (true, _) => ToolStatus::Denied,
            (_, true) => ToolStatus::Error,
            _ => ToolStatus::Ok,
        };
        Outcome {
            call_id: call_id.to_owned(),
            status,
            delta: details.delta(),
            agent: details.agent(),
            text: self
                .options
                .tool_text
                .then(|| clip(&content.map(text).unwrap_or_default(), SEARCH_LIMIT).to_owned()),
        }
    }

    fn assistant(&self, line: &Line) -> Vec<Entry> {
        let Some(message) = &line.message else {
            return Vec::new();
        };
        if line.is_api_error_message {
            return vec![Entry::Say(Body::Notice(Notice {
                kind: NoticeKind::Error,
                text: text::one_line(&text(message.content), 300),
                expandable: false,
            }))];
        }
        let mut entries = Vec::new();
        let model = message.model.filter(|model| !model.starts_with('<'));
        if let Some(model) = model {
            entries.push(Entry::Model(model.to_owned()));
        }
        if let (Some(id), Some(tokens)) = (message.id, &message.usage) {
            let details = tokens.output_tokens_details.as_ref();
            let usage = Usage {
                input: tokens.input_tokens.unwrap_or_default(),
                cache_read: tokens.cache_read_input_tokens.unwrap_or_default(),
                cache_write: tokens.cache_creation_input_tokens.unwrap_or_default(),
                output: tokens.output_tokens.unwrap_or_default(),
                reasoning: details
                    .and_then(|details| details.thinking_tokens)
                    .unwrap_or_default(),
            };
            let writes = tokens.cache_creation.as_ref();
            entries.push(Entry::Request {
                message: hash(id),
                request: Request {
                    model: model.unwrap_or_default().to_owned(),
                    fast: tokens.speed.as_deref() == Some("fast"),
                    usage,
                    hour_write: writes
                        .and_then(|writes| writes.ephemeral_1h_input_tokens)
                        .unwrap_or_default(),
                },
            });
        }
        for part in parts(message.content) {
            let body = match part {
                Part::Text(text) if !text.trim().is_empty() => Body::Reply {
                    text: text.into_owned(),
                },
                Part::Thinking(text) if !text.trim().is_empty() => Body::Thinking {
                    text: text.into_owned(),
                    ms: line.thinking_duration_ms,
                },
                Part::ToolUse { id, name, input } => {
                    let input: tools::Input = serde_json::from_str(input.get()).unwrap_or_default();
                    let mut call = tools::call(id, &name, &input);
                    if self.options.tool_text {
                        call.text = Some(search_text(&input));
                    }
                    Body::Tool(call)
                }
                _ => continue,
            };
            entries.push(Entry::Say(body));
        }
        entries
    }

    fn attachment(&self, span: Span, line: &Line) -> Vec<Entry> {
        let Some(raw) = line
            .attachment
            .filter(|raw| raw.get().contains("\"queued_command\""))
        else {
            return Vec::new();
        };
        let Ok(queued) = serde_json::from_str::<QueuedCommand>(raw.get()) else {
            return Vec::new();
        };
        let said = text(queued.prompt);
        let images = image_refs(span, queued.prompt, None);
        self.input(&said, images).into_iter().collect()
    }
}

fn system(line: &Line) -> Vec<Entry> {
    let content = || {
        let text = serde_json::from_str::<Text>(line.content?.get()).ok()?;
        Some(text.0.into_owned())
    };
    let notice = |kind, text| {
        Entry::Say(Body::Notice(Notice {
            kind,
            text,
            expandable: false,
        }))
    };
    match line.subtype {
        Some("compact_boundary") => {
            let tokens = line.compact_metadata.as_ref();
            let text = tokens.and_then(|tokens| {
                Some(format!(
                    "{} → {}",
                    thousands(tokens.pre_tokens?),
                    thousands(tokens.post_tokens?)
                ))
            });
            vec![notice(NoticeKind::Compaction, text.unwrap_or_default())]
        }
        Some("local_command") => match prompt::classify(&content().unwrap_or_default()) {
            Input::Command(command) => vec![notice(NoticeKind::Command, command)],
            Input::CommandOutput => vec![Entry::CommandOutput],
            _ => Vec::new(),
        },
        Some("api_error") => {
            #[derive(Default, serde::Deserialize)]
            #[serde(default)]
            struct ApiError {
                formatted: Option<String>,
                message: Option<String>,
            }
            let error: ApiError = line
                .error
                .and_then(|raw| serde_json::from_str(raw.get()).ok())
                .unwrap_or_default();
            vec![Entry::Retry(
                error.formatted.or(error.message).unwrap_or_default(),
            )]
        }
        _ => Vec::new(),
    }
}

fn thousands(tokens: u64) -> String {
    format!("{}k", (tokens + 500) / 1000)
}

/// All strings of a tool input, for search.
fn search_text(input: &tools::Input) -> String {
    fn collect(value: &serde_json::Value, out: &mut String) {
        match value {
            serde_json::Value::String(text) => {
                out.push_str(text);
                out.push('\n');
            }
            serde_json::Value::Array(values) => values.iter().for_each(|value| collect(value, out)),
            serde_json::Value::Object(map) => map.values().for_each(|value| collect(value, out)),
            _ => {}
        }
    }
    let mut out = String::new();
    input.values().for_each(|value| collect(value, &mut out));
    out.truncate(clip(&out, SEARCH_LIMIT).len());
    out
}

fn hash(id: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    id.hash(&mut hasher);
    hasher.finish()
}

#[derive(Default)]
struct Timeline {
    head: Head,
    has_set_title: bool,
    items: Vec<Item>,
    /// Item index by tool call id.
    calls: HashMap<String, usize>,
    /// By message. Its parts are separate lines that all repeat the usage.
    requests: BTreeMap<u64, Request>,
    branches: Branches,
    /// Consecutive connection retries shown as one notice.
    retries: Option<(usize, String, u32)>,
}

impl Timeline {
    fn push(&mut self, record: Record) {
        let first_item = self.items.len();
        if !record.entries.is_empty() {
            self.head.updated_at = self.head.updated_at.max(record.at);
        }
        for entry in record.entries {
            self.add(record.span, record.at, entry);
        }
        if let Some(id) = record.id {
            self.branches
                .push(id, record.parent, &self.items, first_item);
        }
    }

    fn add(&mut self, span: Span, at: Option<Millis>, entry: Entry) {
        match entry {
            Entry::ForkedFrom(id) => {
                self.head.forked_from.get_or_insert(id);
            }
            Entry::Title(title, set) => {
                if set || !self.has_set_title {
                    self.head.title = Some(title);
                }
                self.has_set_title |= set;
            }
            Entry::Origin {
                cwd,
                branch,
                version,
                client,
            } => {
                self.head.cwd = self.head.cwd.take().or(cwd);
                self.head.client = self.head.client.take().or(client);
                self.head.branch = branch.or(self.head.branch.take());
                self.head.version = version.or(self.head.version.take());
            }
            Entry::Request { message, request } => {
                self.requests.insert(message, request);
            }
            Entry::Model(model) => {
                if self.head.models.is_empty() {
                    self.head.models.push(model);
                } else if self.model() != Some(&model) {
                    self.say(span, at, setting(&model));
                    if !self.head.models.contains(&model) {
                        self.head.models.push(model);
                    }
                }
            }
            Entry::Say(body) => {
                if let Body::Tool(call) = &body {
                    self.calls.insert(call.call_id.clone(), self.items.len());
                }
                self.say(span, at, body);
            }
            Entry::Outcome(outcome) => self.settle(span, at, *outcome),
            Entry::Companion { call_id } => {
                if let Some(&index) = self.calls.get(&call_id) {
                    self.items[index].spans.push(span);
                }
            }
            Entry::CommandOutput => {
                if let Some(Item {
                    spans,
                    body: Body::Notice(notice),
                    ..
                }) = self.items.last_mut()
                    && notice.kind == NoticeKind::Command
                {
                    notice.expandable = true;
                    spans.push(span);
                }
            }
            Entry::CompactionSummary => {
                if let Some(Item {
                    spans,
                    body: Body::Notice(notice),
                    ..
                }) = self.items.last_mut()
                    && notice.kind == NoticeKind::Compaction
                    && !notice.expandable
                {
                    notice.expandable = true;
                    spans.push(span);
                } else {
                    let kind = NoticeKind::Compaction;
                    let notice = Notice {
                        kind,
                        text: String::new(),
                        expandable: true,
                    };
                    self.say(span, at, Body::Notice(notice));
                }
            }
            Entry::Retry(error) => self.retry(span, at, error),
        }
    }

    fn say(&mut self, span: Span, at: Option<Millis>, body: Body) {
        self.items.push(Item {
            at,
            spans: vec![span],
            superseded: false,
            body,
        });
    }

    /// The model in effect: the last switch, or the first model.
    fn model(&self) -> Option<&String> {
        let switched = self.items.iter().rev().find_map(|item| match &item.body {
            Body::Notice(notice) if notice.kind == NoticeKind::Setting => Some(&notice.text),
            _ => None,
        });
        switched.or(self.head.models.first())
    }

    fn settle(&mut self, span: Span, at: Option<Millis>, outcome: Outcome) {
        let Some(&index) = self.calls.get(&outcome.call_id) else {
            return;
        };
        let item = &mut self.items[index];
        let started = item.at;
        item.spans.push(span);
        let Body::Tool(call) = &mut item.body else {
            return;
        };
        call.status = outcome.status;
        call.ms = started
            .zip(at)
            .map(|(start, end)| (end - start).max(0) as u64);
        call.child = outcome.agent;
        call.delta = match outcome.status {
            ToolStatus::Ok => outcome.delta.or(call.delta),
            _ => None,
        };
        if let (Some(text), Some(output)) = (&mut call.text, outcome.text) {
            text.push_str(&output);
        }
    }

    fn retry(&mut self, span: Span, at: Option<Millis>, error: String) {
        if let Some((index, text, count)) = &mut self.retries
            && *index + 1 == self.items.len()
            && *text == error
        {
            *count += 1;
            if let Body::Notice(notice) = &mut self.items[*index].body {
                notice.text = format!("{error} × {count}");
            }
            return;
        }
        self.retries = Some((self.items.len(), error.clone(), 1));
        let notice = Notice {
            kind: NoticeKind::Error,
            text: error,
            expandable: false,
        };
        self.say(span, at, Body::Notice(notice));
    }

    fn finish(mut self, source: &Source) -> Transcript {
        for index in self.branches.superseded() {
            self.items[index].superseded = true;
        }
        let mut spending = Spending::default();
        for request in self.requests.into_values() {
            spending.add(request);
        }
        self.head.usage = spending.total();
        let mut started = None;
        for item in &mut self.items {
            let Body::Tool(call) = &mut item.body else {
                continue;
            };
            if call.status == ToolStatus::Pending {
                call.delta = None;
            }
            if let Some(agent) = &mut call.child {
                *agent = agent_id(&source.session, agent);
            } else if call.kind == ToolKind::Agent && call.name != "SendMessage" {
                let started = started.get_or_insert_with(|| agents_by_call(source));
                call.child = started.get(&call.call_id).cloned();
            }
        }
        self.head.started_at = self.items.iter().find_map(|item| item.at);
        Transcript {
            head: self.head,
            spending,
            items: self.items,
        }
    }
}

fn setting(model: &str) -> Body {
    let kind = NoticeKind::Setting;
    Body::Notice(Notice {
        kind,
        text: model.to_owned(),
        expandable: false,
    })
}

/// The tree that `parentUuid` spans over the records.
///
/// Most forks are harmless: parallel tool calls and bookkeeping records. A fork
/// is a rewind only when a prompt attaches to a record that already had an
/// answer or another prompt after it. Everything below the earlier siblings was
/// then left by the user.
///
/// Records without items are kept as well, since a prompt can be attached to
/// one.
#[derive(Default)]
struct Branches {
    nodes: Vec<Node>,
    by_id: HashMap<u64, usize>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Parent {
    /// The record starts a conversation.
    None,
    /// The parent is not in the file, so nothing is known about its other
    /// children.
    Missing,
    Node(usize),
}

struct Node {
    parent: Parent,
    items: std::ops::Range<usize>,
    is_prompt: bool,
}

impl Branches {
    fn push(&mut self, id: u64, parent: Option<u64>, items: &[Item], first_item: usize) {
        let is_prompt = items[first_item..]
            .iter()
            .any(|item| matches!(item.body, Body::Prompt(_)));
        let parent = match parent {
            None => Parent::None,
            Some(parent) => match self.by_id.get(&parent) {
                Some(&node) => Parent::Node(node),
                None => Parent::Missing,
            },
        };
        self.by_id.insert(id, self.nodes.len());
        self.nodes.push(Node {
            parent,
            items: first_item..items.len(),
            is_prompt,
        });
    }

    /// Indexes of the items on branches the user left.
    fn superseded(&self) -> Vec<usize> {
        let mut children: HashMap<Parent, Vec<usize>> = HashMap::new();
        for (index, node) in self.nodes.iter().enumerate() {
            children.entry(node.parent).or_default().push(index);
        }
        children.remove(&Parent::Missing);
        let mut left = Vec::new();
        for siblings in children.values().filter(|siblings| siblings.len() > 1) {
            let Some(last) = siblings
                .iter()
                .rposition(|&node| self.nodes[node].is_prompt)
            else {
                continue;
            };
            for &sibling in &siblings[..last] {
                let mut below = Vec::new();
                let mut open = vec![sibling];
                let mut has_prompt = false;
                while let Some(node) = open.pop() {
                    has_prompt |= self.nodes[node].is_prompt;
                    below.extend(self.nodes[node].items.clone());
                    open.extend(children.get(&Parent::Node(node)).into_iter().flatten());
                }
                if has_prompt {
                    left.append(&mut below);
                }
            }
        }
        left
    }
}
