use std::collections::HashMap;
use std::collections::HashSet;

use hh_core::Author;
use hh_core::Body;
use hh_core::Item;
use hh_core::LoadOptions;
use hh_core::Millis;
use hh_core::Notice;
use hh_core::NoticeKind;
use hh_core::Prompt;
use hh_core::Request;
use hh_core::Result;
use hh_core::Source;
use hh_core::Span;
use hh_core::ToolCall;
use hh_core::ToolKind;
use hh_core::ToolStatus;
use hh_core::Transcript;
use hh_core::Usage;
use hh_core::text::one_line;

use crate::output::Output;
use crate::records::Event;
use crate::records::Origin;
use crate::records::Record;
use crate::records::Tier;
use crate::records::{self};
use crate::rollout::Thread;
use crate::tools;

pub(crate) fn load(source: &Source, thread: &Thread, options: LoadOptions) -> Result<Transcript> {
    let mut timeline = Timeline::default();
    let mut deliveries = HashMap::<_, Vec<usize>>::new();
    for (index, segment) in thread.segments.iter().enumerate() {
        let mut counters = Counters::default();
        let records = thread.scan(index, |span, bytes| {
            records::decode(span, bytes, &source.id, thread.skip, options.tool_text)
        })?;
        let mut records = records.into_iter().peekable();
        while let Some(mut record) = records.next() {
            // Consume one pair at a time. Consecutive searches can have identical actions.
            if let Some(next) = records.peek() {
                if repeats_search(&next.event, &record.event) {
                    records.next();
                } else if repeats_search(&record.event, &next.event) {
                    record = records.next().unwrap();
                }
            }
            let Record { at, span, event } = record;
            timeline.at = at;
            timeline.span = Some(span);
            timeline.superseded = segment
                .end
                .is_some_and(|end| span.offset % crate::rollout::SEGMENT >= end);
            let head = &mut timeline.transcript.head;
            if at.is_some() {
                head.updated_at = at
            }
            match event {
                Event::Meta {
                    head: meta,
                    subagent,
                    fork,
                } => {
                    if index == 0 {
                        *head = *meta;
                        head.started_at = head.started_at.or(at);
                        head.updated_at = at;
                        timeline.agent = subagent;
                    } else if meta.version.is_some() {
                        head.version = meta.version;
                    }
                    counters.inherited = fork || index > 0;
                }
                Event::Usage {
                    total,
                    last,
                    thread,
                    model,
                } => {
                    let model = model.as_deref().or(timeline.current_model.as_deref());
                    counters.record(total, last, thread, model, timeline.tier);
                }
                Event::Encrypted(address) => {
                    deliveries
                        .entry(address)
                        .or_default()
                        .push(timeline.transcript.items.len());
                    timeline.push(Body::Notice(Notice {
                        kind: NoticeKind::Background,
                        text: String::new(),
                        expandable: false,
                    }));
                }
                other => timeline.consume(other),
            }
        }
        for request in counters.requests {
            timeline.transcript.spending.add(request);
        }
    }
    timeline.transcript.head.forked_from = thread.forked_from.clone();
    timeline.transcript.head.usage = timeline.transcript.spending.total();
    for (address, indices) in deliveries {
        let messages = thread
            .mailbox
            .messages(&address)
            .filter(|sent| sent.len() == indices.len());
        for (n, index) in indices.into_iter().enumerate() {
            let item = &mut timeline.transcript.items[index];
            if let Some(sent) = messages {
                item.body = Body::Prompt(Prompt {
                    text: sent[n].clone(),
                    author: Author::Agent,
                    images: Vec::new(),
                });
            } else if let Body::Notice(notice) = &mut item.body {
                notice.text = format!("Encrypted message from {}", address.from);
            }
        }
    }
    for item in &mut timeline.transcript.items {
        if let Body::Tool(call) = &mut item.body {
            if call.status != ToolStatus::Ok {
                call.delta = None;
            }
            if call.kind == ToolKind::Agent {
                continue;
            }
            if let Some(name) = call
                .child
                .as_ref()
                .and_then(|id| thread.mailbox.labels.get(id))
            {
                call.title = one_line(name, 160);
            } else if tools::agent_action(&call.name)
                && let Some((_, name)) = call.title.rsplit_once('/')
                && call.title.starts_with("/root/")
            {
                call.title = name.to_owned();
            }
        }
    }
    *thread.image_indices.write().unwrap() = timeline.image_indices;
    let mut index = 0;
    timeline.transcript.items.retain(|_| {
        let keep = !timeline.hidden.contains(&index);
        index += 1;
        keep
    });
    Ok(timeline.transcript)
}

fn repeats_search(response: &Event, completion: &Event) -> bool {
    matches!((response, completion),
        (Event::Call(call, Some(action)), Event::Complete(_, Some(projected)))
            if call.call_id.is_empty() && action == projected
    )
}

#[derive(Default)]
struct Counters {
    inherited: bool,
    thread: bool,
    total: Option<Usage>,
    baseline: Usage,
    requests: Vec<Request>,
}

fn subtract(value: Usage, base: Usage) -> Usage {
    Usage {
        input: value.input.saturating_sub(base.input),
        cache_read: value.cache_read.saturating_sub(base.cache_read),
        cache_write: value.cache_write.saturating_sub(base.cache_write),
        output: value.output.saturating_sub(base.output),
        reasoning: value.reasoning.saturating_sub(base.reasoning),
    }
}

impl Counters {
    fn record(
        &mut self,
        total: Usage,
        last: Option<Usage>,
        thread: bool,
        model: Option<&str>,
        tier: Tier,
    ) {
        if self.thread && !thread {
            return;
        }
        if thread && !self.thread {
            self.thread = true;
            // Keep an older prefix only if the thread counter continues it.
            if self.inherited || self.total != last.map(|last| subtract(total, last)) {
                self.requests.clear();
                self.total = None;
            }
        }
        if self.inherited
            && self.total.is_none()
            && let Some(last) = last
        {
            self.baseline = subtract(total, last);
        }
        let previous = self.total.replace(total).unwrap_or(self.baseline);
        let mut usage = if total.total() < previous.total() {
            total
        } else {
            subtract(total, previous)
        };
        if let Some(last) = last {
            // A gap in the records must not lengthen the known prompt.
            let missing = subtract(usage, last);
            if missing != Usage::default() {
                self.requests.push(Request {
                    usage: missing,
                    ..Request::default()
                });
                usage = subtract(usage, missing);
            }
        }
        if usage != Usage::default() {
            let model = model.filter(|_| tier != Tier::Unknown);
            self.requests.push(Request {
                model: model.unwrap_or_default().to_owned(),
                fast: tier == Tier::Fast,
                usage,
                hour_write: 0,
            });
        }
    }
}

#[derive(Default)]
struct Timeline {
    transcript: Transcript,
    at: Option<Millis>,
    span: Option<Span>,
    superseded: bool,
    agent: bool,
    current_model: Option<String>,
    tier: Tier,
    turn: Option<usize>,
    turns: Vec<usize>,
    turn_errors: HashSet<String>,
    origin: Option<Origin>,
    calls: HashMap<String, usize>,
    aliases: HashMap<String, String>,
    wrappers: Vec<usize>,
    image_views: HashMap<usize, Vec<usize>>,
    image_indices: HashMap<u64, usize>,
    hidden: HashSet<usize>,
}

impl Timeline {
    fn error(&mut self, message: &str) {
        self.push(Body::Notice(Notice {
            kind: NoticeKind::Error,
            text: one_line(message, 200),
            expandable: message.len() > 200 || message.contains('\n'),
        }));
    }

    fn push(&mut self, body: Body) {
        self.origin = None;
        self.transcript.items.push(Item {
            at: self.at,
            spans: self.span.into_iter().collect(),
            superseded: self.superseded,
            body,
        });
    }

    fn consume(&mut self, event: Event) {
        match event {
            Event::Start => {
                self.origin = None;
                self.turn = Some(self.transcript.items.len());
                self.turn_errors.clear();
            }
            Event::Error(message) => {
                self.error(&message);
                self.turn_errors.insert(message);
            }
            Event::End(error) => {
                if let Some(message) = error
                    && !self.turn_errors.contains(&message)
                {
                    self.error(&message);
                }
                self.turn_errors.clear();
                self.turn = None;
                self.origin = None;
            }
            Event::Model(model) => {
                let models = &mut self.transcript.head.models;
                if !models.contains(&model) {
                    models.push(model.clone())
                }
                if self
                    .current_model
                    .as_ref()
                    .is_some_and(|previous| *previous != model)
                {
                    self.push(Body::Notice(Notice {
                        kind: NoticeKind::Setting,
                        text: model.clone(),
                        expandable: false,
                    }));
                }
                self.current_model = Some(model);
            }
            Event::Tier(tier) => self.tier = tier,
            Event::Message(body, origin) => self.message(body, origin),
            Event::Call(mut call, _) => {
                if matches!(
                    call.name.as_str(),
                    "web_search_call" | "image_generation_call"
                ) && self.calls.contains_key(&call.call_id)
                {
                    return;
                }
                let index = self.transcript.items.len();
                if matches!(
                    call.name.as_str(),
                    "exec" | "code_mode" | "exec_js" | "wait"
                ) && call.kind != ToolKind::Agent
                {
                    self.wrappers.push(index);
                }
                if (tools::agent_action(&call.name) || call.name == "wait")
                    && !call.name.ends_with("list_agents")
                    && call.child.is_none()
                {
                    call.child = self.aliases.get(&call.title).cloned();
                }
                if !call.call_id.is_empty() {
                    self.calls.insert(call.call_id.clone(), index);
                }
                self.push(Body::Tool(call));
            }
            Event::Complete(call, _) => self.complete(call),
            Event::Output(out) => self.output(out),
            Event::Link { call, child, path } => {
                if !child.is_empty() {
                    if !path.is_empty() {
                        if let Some(name) = path.rsplit('/').next() {
                            self.aliases.insert(name.into(), child.clone());
                        }
                        self.aliases.insert(path, child.clone());
                    }
                    if let Some(&index) = self.calls.get(&call)
                        && let Body::Tool(tool) = &mut self.transcript.items[index].body
                        && !tool.name.ends_with("list_agents")
                    {
                        tool.child = Some(child);
                    }
                }
            }
            Event::Notice(notice) => {
                if notice.kind == NoticeKind::Compaction
                    && let Some(item) = self.transcript.items.last_mut()
                    && let Body::Notice(previous) = &mut item.body
                    && previous.kind == NoticeKind::Compaction
                    && (!notice.expandable || !previous.expandable)
                {
                    if notice.expandable {
                        *previous = notice;
                        item.spans = self.span.into_iter().collect();
                    }
                    return;
                }
                self.push(Body::Notice(notice));
            }
            Event::Rollback(count) => {
                if count > 0 && !self.turns.is_empty() {
                    let index = self.turns.len().saturating_sub(count);
                    for item in &mut self.transcript.items[self.turns[index]..] {
                        item.superseded = true;
                    }
                    self.turns.truncate(index);
                    self.turn = None;
                    self.turn_errors.clear();
                    self.origin = None;
                }
            }
            Event::Meta { .. } | Event::Encrypted(_) | Event::Usage { .. } => unreachable!(),
        }
    }

    fn message(&mut self, mut body: Body, origin: Origin) {
        if let Body::Prompt(p) = &mut body
            && self.agent
        {
            p.author = Author::Agent
        }
        if let Some(previous) = self.origin
            && previous != origin
            && origin != Origin::Agent
            && previous != Origin::Agent
            && let Some(item) = self.transcript.items.last_mut()
            && std::mem::discriminant(&body) == std::mem::discriminant(&item.body)
        {
            if origin == Origin::Projected || previous == Origin::Legacy {
                if let (Body::Prompt(old), Body::Prompt(new)) = (&mut item.body, &mut body)
                    && new.images.is_empty()
                {
                    new.images = std::mem::take(&mut old.images);
                }
                item.body = body;
                item.spans.extend(self.span);
            }
            return;
        }
        if matches!(body, Body::Prompt(_)) && !self.superseded {
            let start = self.turn.unwrap_or(self.transcript.items.len());
            if self.turns.last() != Some(&start) {
                self.turns.push(start);
            }
        }
        self.push(body);
        self.origin = Some(origin);
    }

    fn complete(&mut self, call: ToolCall) {
        if let Some(&index) = self.calls.get(&call.call_id) {
            let item = &mut self.transcript.items[index];
            if let Body::Tool(original) = &mut item.body {
                original.ms = call.ms.or(original.ms);
                original.status = call.status;
                if call.delta.is_some() {
                    original.delta = call.delta;
                    original.title = call.title.clone();
                }
                if original.kind == ToolKind::Shell
                    && matches!(call.kind, ToolKind::Read | ToolKind::Search)
                {
                    original.kind = call.kind;
                    original.title = call.title;
                    original.subtitle = call.subtitle;
                }
                if original.text.is_some() {
                    original.text = call.text;
                }
                item.spans.extend(self.span);
            }
            return;
        }
        if !call.call_id.is_empty() {
            self.calls
                .insert(call.call_id.clone(), self.transcript.items.len());
        }
        if let Some(&wrapper) = self.wrappers.last() {
            self.hidden.insert(wrapper);
            if call.name == "view_image" {
                self.image_views
                    .entry(wrapper)
                    .or_default()
                    .push(self.transcript.items.len());
            }
        }
        self.push(Body::Tool(call));
    }

    fn output(&mut self, out: Output) {
        let Some(&index) = self.calls.get(&out.id) else {
            return;
        };
        self.wrappers.retain(|idx| *idx != index);
        if let Some(views) = self.image_views.remove(&index) {
            for (position, view) in views.into_iter().enumerate() {
                let item = &mut self.transcript.items[view];
                self.image_indices.insert(item.spans[0].offset, position);
                item.spans.extend(self.span);
            }
        }
        let item = &mut self.transcript.items[index];
        let Body::Tool(call) = &mut item.body else {
            return;
        };
        item.spans.extend(self.span);
        if call.status == ToolStatus::Pending || out.status != ToolStatus::Ok {
            call.status = out.status
        }
        if (tools::agent_action(&call.name) || call.name == "wait")
            && !call.name.ends_with("list_agents")
            && call.child.is_none()
        {
            call.child = out.child;
        }
        if call.ms.is_none() {
            call.ms = out
                .ms
                .or_else(|| u64::try_from(self.at?.checked_sub(item.at?)?).ok());
        }
        if let (Some(input), Some(text)) = (&mut call.text, out.text)
            && item.spans.len() == 2
        {
            tools::append(input, text.trim_start_matches('\n'));
        }
    }
}
