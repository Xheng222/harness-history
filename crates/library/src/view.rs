//! A thread as the reader shows it: rendered items, grouped into sections.

use hh_core::*;
use hh_render as render;
use rayon::prelude::*;
use serde::Serialize;
use ts_rs::TS;

use crate::pack::Thread;
use crate::prices::Cost;
use crate::prices::Prices;

/// Longest text of a detail block that is rendered at once, in bytes.
const DETAIL_LIMIT: usize = 200 << 10;

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct ThreadView {
    /// Key of the session.
    pub key: String,
    pub thread: String,
    pub title: String,
    pub agent: Option<Agent>,
    /// Threads above this one, main thread first.
    pub parents: Vec<Crumb>,
    pub head: Head,
    pub cost: Option<Cost>,
    pub path: String,
    /// Every sub agent of the session.
    pub agents: Vec<AgentView>,
    pub items: Vec<ItemView>,
    pub sections: Vec<Section>,
    /// Files changed in this thread.
    pub files: Vec<FileView>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct Crumb {
    pub thread: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct AgentView {
    pub thread: String,
    pub parent: String,
    pub kind: Option<String>,
    pub task: String,
    pub model: Option<String>,
    pub tools: u32,
    #[ts(type = "number")]
    pub tokens: u64,
    pub cost: Option<Cost>,
    #[ts(type = "number | null")]
    pub started_at: Option<Millis>,
    #[ts(type = "number | null")]
    pub updated_at: Option<Millis>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct FileView {
    pub path: String,
    pub delta: Delta,
    /// Items that changed the file.
    pub items: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct ItemView {
    #[ts(type = "number | null")]
    pub at: Option<Millis>,
    #[serde(flatten)]
    pub body: BodyView,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum BodyView {
    Prompt {
        html: String,
        /// Start of the text, for the outline.
        line: String,
        images: Vec<ImageView>,
        author: Author,
    },
    Reply {
        html: String,
    },
    Thinking {
        html: String,
        ms: Option<u32>,
    },
    Tool {
        kind: ToolKind,
        name: String,
        title: String,
        subtitle: Option<String>,
        status: ToolStatus,
        ms: Option<u32>,
        delta: Option<Delta>,
        child: Option<String>,
    },
    Notice {
        kind: NoticeKind,
        text: String,
        expandable: bool,
    },
}

/// Items are read as a sequence of messages with the work between them folded
/// away. `to` is exclusive.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum Section {
    /// A prompt, a final answer, or an event on the level of the conversation.
    Item { index: u32 },
    /// Reasoning, tool calls and remarks made along the way.
    Work {
        from: u32,
        to: u32,
        tools: Vec<ToolCount>,
        thoughts: u32,
        remarks: u32,
        errors: u32,
        delta: Delta,
        ms: Option<u32>,
    },
    /// A branch the user left.
    Rewound { from: u32, to: u32 },
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[ts(export)]
pub struct ToolCount {
    pub kind: ToolKind,
    pub count: u32,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct ImageView {
    /// Address for `Library::image`.
    pub src: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum BlockView {
    Text {
        style: TextStyle,
        role: Role,
        lang: Option<String>,
        html: String,
        /// Full size in bytes when only the start is included.
        clipped: Option<u32>,
    },
    Diff {
        path: String,
        change: Change,
        delta: Delta,
        html: String,
        #[ts(type = "number | null")]
        clipped: Option<u32>,
    },
    Image(ImageView),
    File {
        path: String,
        bytes: Option<u32>,
        exists: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum TextStyle {
    Code,
    Output,
    Markdown,
}

/// Names an embedded image across the boundary to the UI.
pub struct ImageAddress {
    pub key: String,
    pub thread: String,
    pub blob: BlobRef,
}

impl ImageAddress {
    fn view(key: &str, thread: &str, blob: &BlobRef) -> ImageView {
        let Span { offset, len } = blob.span;
        ImageView {
            src: format!("{key}|{thread}|{offset}|{len}|{}", blob.index),
            width: blob.size.map(|size| size.0),
            height: blob.size.map(|size| size.1),
        }
    }

    pub fn parse(src: &str) -> Option<Self> {
        let mut parts = src.split('|');
        let (key, thread) = (parts.next()?.to_owned(), parts.next()?.to_owned());
        let mut number = || parts.next()?.parse::<u64>().ok();
        let span = Span {
            offset: number()?,
            len: number()? as u32,
        };
        let index = number()? as u32;
        let blob = BlobRef {
            span,
            index,
            media_type: String::new(),
            size: None,
        };
        Some(Self { key, thread, blob })
    }
}

impl ThreadView {
    pub fn new(
        key: &str,
        threads: &[Thread],
        source: &Source,
        transcript: &Transcript,
        prices: Option<&Prices>,
    ) -> Self {
        let cwd = transcript.head.cwd.as_deref();
        let items: Vec<ItemView> = transcript
            .items
            .par_iter()
            .map(|item| ItemView {
                at: item.at,
                body: body(key, source, threads, cwd, item),
            })
            .collect();
        Self {
            key: key.to_owned(),
            thread: source.id.clone(),
            title: title(threads, &source.id),
            agent: source.agent.clone(),
            parents: parents(threads, source),
            head: transcript.head.clone(),
            cost: prices.and_then(|prices| prices.cost([&transcript.spending])),
            path: source.path.to_string_lossy().into_owned(),
            agents: agents(threads, prices),
            sections: sections(&transcript.items),
            files: files(&transcript.items, cwd),
            items,
        }
    }
}

fn title(threads: &[Thread], id: &str) -> String {
    let Some(thread) = threads.iter().find(|thread| thread.source.id == id) else {
        return String::new();
    };
    let Thread { source, summary } = thread;
    let task = source.agent.as_ref().and_then(|agent| agent.task.as_ref());
    let title = task
        .or(source.title.as_ref())
        .or(summary.head.title.as_ref());
    title.unwrap_or(&summary.preview).clone()
}

fn parents(threads: &[Thread], source: &Source) -> Vec<Crumb> {
    let mut crumbs = Vec::new();
    let mut parent = source.parent.as_ref();
    // The bound guards against threads that name each other as parent.
    while let Some(id) = parent.filter(|_| crumbs.len() < threads.len()) {
        crumbs.push(Crumb {
            thread: id.clone(),
            title: title(threads, id),
        });
        let above = threads.iter().find(|thread| thread.source.id == *id);
        parent = above.and_then(|thread| thread.source.parent.as_ref());
    }
    crumbs.reverse();
    crumbs
}

fn agents(threads: &[Thread], prices: Option<&Prices>) -> Vec<AgentView> {
    let agents = threads.iter().filter_map(|Thread { source, summary }| {
        Some(AgentView {
            thread: source.id.clone(),
            parent: source.parent.clone()?,
            kind: source.agent.as_ref().and_then(|agent| agent.kind.clone()),
            task: title(threads, &source.id),
            model: summary.head.models.last().cloned(),
            tools: summary.tools,
            tokens: summary.head.usage.total(),
            cost: prices.and_then(|prices| prices.cost([&summary.spending])),
            started_at: summary.head.started_at,
            updated_at: summary.head.updated_at,
        })
    });
    agents.collect()
}

fn body(
    key: &str,
    source: &Source,
    threads: &[Thread],
    cwd: Option<&str>,
    item: &Item,
) -> BodyView {
    let short = |ms: Option<u64>| ms.map(|ms| ms.min(u32::MAX.into()) as u32);
    match &item.body {
        Body::Prompt(prompt) => BodyView::Prompt {
            html: match prompt.author {
                Author::User => render::typed(&prompt.text),
                Author::Agent => render::markdown(&prompt.text),
            },
            line: text::one_line(&prompt.text, 160),
            images: prompt
                .images
                .iter()
                .map(|image| ImageAddress::view(key, &source.id, image))
                .collect(),
            author: prompt.author,
        },
        Body::Reply { text } => BodyView::Reply {
            html: render::markdown(text),
        },
        Body::Thinking { text, ms } => BodyView::Thinking {
            html: render::markdown(text),
            ms: short(*ms),
        },
        Body::Tool(call) => {
            let is_path = matches!(call.kind, ToolKind::Read | ToolKind::Edit);
            // A call that starts an agent in the background returns at once, so the time
            // that counts is the one the agent took.
            let child = call.child.as_ref().filter(|_| call.kind == ToolKind::Agent);
            let agent = child.and_then(|id| threads.iter().find(|thread| thread.source.id == *id));
            let span = agent.and_then(|thread| {
                let Head {
                    started_at,
                    updated_at,
                    ..
                } = &thread.summary.head;
                Some(((*updated_at)? - (*started_at)?).max(0) as u64)
            });
            BodyView::Tool {
                kind: call.kind,
                name: call.name.clone(),
                title: if is_path {
                    inside(&call.title, cwd)
                } else {
                    call.title.clone()
                },
                subtitle: match call.kind {
                    ToolKind::Search => call.subtitle.as_ref().map(|path| inside(path, cwd)),
                    _ => call.subtitle.clone(),
                },
                status: call.status,
                ms: short(span.or(call.ms)),
                delta: call.delta,
                child: call.child.clone(),
            }
        }
        Body::Notice(notice) => BodyView::Notice {
            kind: notice.kind,
            text: notice.text.clone(),
            expandable: notice.expandable,
        },
    }
}

/// A path below the working directory without the directory.
fn inside(path: &str, cwd: Option<&str>) -> String {
    let relative = cwd.and_then(|cwd| {
        let cwd = cwd.trim_end_matches(['/', '\\']);
        let (start, rest) = (path.get(..cwd.len())?, path.get(cwd.len()..)?);
        let same =
            |a: char, b: char| a.eq_ignore_ascii_case(&b) || "/\\".contains(a) && "/\\".contains(b);
        let is_below = start.chars().zip(cwd.chars()).all(|(a, b)| same(a, b));
        rest.strip_prefix(['/', '\\']).filter(|_| is_below)
    });
    relative.unwrap_or(path).to_owned()
}

fn files(items: &[Item], cwd: Option<&str>) -> Vec<FileView> {
    let mut files: Vec<FileView> = Vec::new();
    for (index, item) in items
        .iter()
        .enumerate()
        .filter(|(_, item)| !item.superseded)
    {
        let Body::Tool(call) = &item.body else {
            continue;
        };
        if call.kind != ToolKind::Edit || call.status != ToolStatus::Ok || call.title.is_empty() {
            continue;
        }
        let path = inside(&call.title, cwd);
        let delta = call.delta.unwrap_or_default();
        match files.iter_mut().find(|file| file.path == path) {
            Some(file) => {
                file.delta += delta;
                file.items.push(index as u32);
            }
            None => files.push(FileView {
                path,
                delta,
                items: vec![index as u32],
            }),
        }
    }
    files
}

fn sections(items: &[Item]) -> Vec<Section> {
    let mut sections = Vec::new();
    let mut index = 0;
    while index < items.len() {
        let run = |keep: &dyn Fn(usize) -> bool| {
            (index..items.len())
                .take_while(|&index| keep(index))
                .last()
                .map_or(index, |last| last + 1)
        };
        let to = run(&|index| items[index].superseded);
        if to > index {
            sections.push(Section::Rewound {
                from: index as u32,
                to: to as u32,
            });
            index = to;
            continue;
        }
        let to = run(&|index| !items[index].superseded && !stands_alone(items, index));
        if to > index {
            sections.push(work(items, index, to));
            index = to;
            continue;
        }
        sections.push(Section::Item {
            index: index as u32,
        });
        index += 1;
    }
    sections
}

/// Whether an item belongs to the conversation and not to the work in between.
fn stands_alone(items: &[Item], index: usize) -> bool {
    match &items[index].body {
        Body::Prompt(_) => true,
        Body::Notice(notice) => match notice.kind {
            NoticeKind::Error => ends_run(&items[index + 1..]),
            NoticeKind::Background => false,
            _ => true,
        },
        Body::Reply { .. } => ends_run(&items[index + 1..]),
        Body::Thinking { .. } | Body::Tool(_) => false,
    }
}

/// Whether the model stops here: no tool call follows before the next input.
fn ends_run(rest: &[Item]) -> bool {
    for item in rest.iter().filter(|item| !item.superseded) {
        match &item.body {
            Body::Tool(_) => return false,
            Body::Prompt(_) => return true,
            Body::Notice(notice)
                if matches!(
                    notice.kind,
                    NoticeKind::Background | NoticeKind::Interrupted
                ) =>
            {
                return true;
            }
            _ => {}
        }
    }
    true
}

fn work(items: &[Item], from: usize, to: usize) -> Section {
    let mut tools: Vec<ToolCount> = Vec::new();
    let (mut thoughts, mut remarks, mut errors) = (0, 0, 0);
    let mut delta = Delta::default();
    for item in &items[from..to] {
        match &item.body {
            Body::Tool(call) => {
                match tools.iter_mut().find(|tool| tool.kind == call.kind) {
                    Some(tool) => tool.count += 1,
                    None => tools.push(ToolCount {
                        kind: call.kind,
                        count: 1,
                    }),
                }
                errors += u32::from(call.status == ToolStatus::Error);
                delta += call.delta.unwrap_or_default();
            }
            Body::Thinking { .. } => thoughts += 1,
            Body::Reply { .. } => remarks += 1,
            Body::Notice(notice) => errors += u32::from(notice.kind == NoticeKind::Error),
            Body::Prompt(_) => {}
        }
    }
    tools.sort_by_key(|tool| std::cmp::Reverse(tool.count));
    let start = items[from].at;
    // The next item starts when the last step ends.
    let end = items.get(to).and_then(|item| item.at).or_else(|| {
        let last = &items[to - 1];
        let ms = if let Body::Tool(call) = &last.body {
            call.ms
        } else {
            None
        };
        Some(last.at? + ms.unwrap_or_default() as Millis)
    });
    let ms = start
        .zip(end)
        .map(|(start, end)| (end - start).clamp(0, u32::MAX.into()) as u32);
    let (from, to) = (from as u32, to as u32);
    Section::Work {
        from,
        to,
        tools,
        thoughts,
        remarks,
        errors,
        delta,
        ms,
    }
}

/// Render the detail of an item. Long texts are cut unless `full` is set.
pub fn blocks(
    key: &str,
    thread: &str,
    cwd: Option<&str>,
    blocks: Vec<Block>,
    full: bool,
) -> Vec<BlockView> {
    let clip = |text: String| {
        let size = text.len();
        if full || size <= DETAIL_LIMIT {
            return (text, None);
        }
        (
            text::clip(&text, DETAIL_LIMIT).to_owned(),
            Some(size as u32),
        )
    };
    let views = blocks.into_iter().map(|block| match block {
        Block::Code { role, lang, text } => {
            let (text, clipped) = clip(text);
            let html = render::code(lang.as_deref(), &text);
            BlockView::Text {
                style: TextStyle::Code,
                role,
                lang,
                html,
                clipped,
            }
        }
        Block::Output { role, text } => {
            let (text, clipped) = clip(text);
            let html = render::ansi(&text);
            BlockView::Text {
                style: TextStyle::Output,
                role,
                lang: None,
                html,
                clipped,
            }
        }
        Block::Markdown { role, text } => {
            let (text, clipped) = clip(text);
            let html = render::markdown(&text);
            BlockView::Text {
                style: TextStyle::Markdown,
                role,
                lang: None,
                html,
                clipped,
            }
        }
        Block::Diff(mut diff) => {
            let delta = diff.delta();
            let clipped = if full { None } else { clip_diff(&mut diff) };
            BlockView::Diff {
                path: inside(&diff.path, cwd),
                delta,
                html: render::diff(&diff),
                change: diff.change,
                clipped,
            }
        }
        Block::Image(blob) => BlockView::Image(ImageAddress::view(key, thread, &blob)),
        Block::File { path, bytes } => BlockView::File {
            exists: path.is_file(),
            path: path.to_string_lossy().into_owned(),
            bytes: bytes.map(|bytes| bytes as u32),
        },
    });
    views.collect()
}

/// Cut a diff at the limit. Returns the whole size when something was cut.
fn clip_diff(diff: &mut FileDiff) -> Option<u32> {
    let mut size = 0;
    for hunk in &mut diff.hunks {
        hunk.lines.retain_mut(|line| {
            let rest = DETAIL_LIMIT.saturating_sub(size);
            size += line.len();
            line.truncate(text::clip(line, rest).len());
            rest > 0
        });
    }
    diff.hunks.retain(|hunk| !hunk.lines.is_empty());
    (size > DETAIL_LIMIT).then_some(size as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(kinds: &str) -> Vec<Item> {
        let body = |kind| match kind {
            'P' => Body::Prompt(Prompt::default()),
            'R' | 'r' => Body::Reply {
                text: String::new(),
            },
            't' => Body::Thinking {
                text: String::new(),
                ms: None,
            },
            'x' => Body::Tool(ToolCall::default()),
            kind => Body::Notice(Notice {
                kind: match kind {
                    'C' => NoticeKind::Compaction,
                    'b' => NoticeKind::Background,
                    _ => NoticeKind::Error,
                },
                text: String::new(),
                expandable: false,
            }),
        };
        let item = |kind| Item {
            at: None,
            spans: Vec::new(),
            superseded: false,
            body: body(kind),
        };
        kinds.chars().map(item).collect()
    }

    /// Sections as text: items by their letter, work in parentheses.
    fn shape(kinds: &str) -> String {
        let at = |from: u32, to: u32| &kinds[from as usize..to as usize];
        let sections = sections(&items(kinds))
            .into_iter()
            .map(|section| match section {
                Section::Item { index } => at(index, index + 1).to_owned(),
                Section::Work { from, to, .. } => format!("({})", at(from, to)),
                Section::Rewound { from, to } => format!("~{}~", at(from, to)),
            });
        sections.collect()
    }

    #[test]
    fn separates_answers_from_remarks() {
        assert_eq!(shape("PtrxtrxR"), "P(txtrxt)R".replace("txtrxt", "trxtrx"));
        assert_eq!(shape("PRRPxR"), "PRRP(x)R");
        assert_eq!(shape("PxrCxR"), "P(xr)C(x)R");
    }

    #[test]
    fn keeps_answers_given_before_a_background_result() {
        assert_eq!(shape("PxRbtxR"), "P(x)R(btx)R");
    }

    #[test]
    fn an_error_stands_alone_only_at_the_end() {
        assert_eq!(shape("PxexR"), "P(xex)R");
        assert_eq!(shape("PxePxR"), "P(x)eP(x)R");
    }

    #[test]
    fn folds_rewound_branches() {
        let mut items = items("PRPR");
        items[0].superseded = true;
        items[1].superseded = true;
        assert_eq!(sections(&items)[0], Section::Rewound { from: 0, to: 2 });
        assert_eq!(sections(&items).len(), 3);
    }

    #[test]
    fn shortens_paths_below_the_working_directory() {
        let cwd = Some("F:\\work\\atlas");
        assert_eq!(inside("f:/work/atlas/src/a.rs", cwd), "src/a.rs");
        assert_eq!(
            inside("F:\\work\\atlas2\\a.rs", cwd),
            "F:\\work\\atlas2\\a.rs"
        );
        assert_eq!(inside("F:\\工作", Some("F:\\工作区")), "F:\\工作");
    }

    #[test]
    fn cuts_long_diffs() {
        let mut diff = FileDiff {
            path: "a.txt".into(),
            change: hh_core::Change::Create,
            hunks: vec![hh_core::Hunk {
                old_start: 0,
                new_start: 1,
                lines: vec!["+".repeat(DETAIL_LIMIT / 2); 3],
            }],
        };
        let size = 3 * (DETAIL_LIMIT / 2);
        assert_eq!(clip_diff(&mut diff), Some(size as u32));
        assert_eq!(diff.hunks[0].lines.len(), 2);
        assert_eq!(clip_diff(&mut diff), None);
    }

    #[test]
    fn image_addresses_round_trip() {
        let blob = BlobRef {
            span: Span {
                offset: 12,
                len: 34,
            },
            index: 2,
            media_type: "image/png".into(),
            size: None,
        };
        let view = ImageAddress::view("active:claude:a", "a/agent-b", &blob);
        let address = ImageAddress::parse(&view.src).unwrap();
        assert_eq!(
            (address.key.as_str(), address.thread.as_str()),
            ("active:claude:a", "a/agent-b")
        );
        assert_eq!((address.blob.span, address.blob.index), (blob.span, 2));
    }
}
