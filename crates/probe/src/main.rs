//! Command line view of one adapter, for checking it against real history and
//! timing it.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use anyhow::Context;
use anyhow::Result;
use anyhow::bail;
use hh_core::Adapter;
use hh_core::Block;
use hh_core::Body;
use hh_core::LoadOptions;
use hh_core::Source;
use hh_core::Summary;
use rayon::prelude::*;

const USAGE: &str = "\
usage: hh-probe <claude|codex|antigravity> [--home <dir>] <command>
  list                    sessions with their sub agents
  show <thread>           items of a thread, one per line
  detail <thread> <item>  blocks behind an item
  files <session>         files owned by a session
  bench                   time discovery, a full index pass and the largest thread
  check                   load every thread and the detail of every item";

fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut home = None;
    if let Some(at) = args.iter().position(|arg| arg == "--home") {
        home = Some(args.get(at + 1).context(USAGE)?.into());
        args.drain(at..at + 2);
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (harness, command) = args.split_first().context(USAGE)?;
    let adapter: Arc<dyn Adapter> = match *harness {
        "claude" => Arc::new(hh_claude::Claude::new(
            home.or_else(hh_claude::Claude::default_home)
                .context("no home")?,
        )),
        "codex" => Arc::new(hh_codex::Codex::new(
            home.or_else(hh_codex::Codex::default_home)
                .context("no home")?,
        )),
        "antigravity" => Arc::new(hh_antigravity::Antigravity::new(
            home.or_else(hh_antigravity::Antigravity::default_home)
                .context("no home")?,
        )),
        _ => bail!(USAGE),
    };
    match command {
        ["list"] => list(&*adapter),
        ["show", thread] => show(&*adapter, thread),
        ["detail", thread, item] => detail(&*adapter, thread, item.parse()?),
        ["files", session] => files(&*adapter, session),
        ["bench"] => bench(&*adapter),
        ["check"] => check(&*adapter),
        _ => bail!(USAGE),
    }
}

fn find(adapter: &dyn Adapter, thread: &str) -> Result<Source> {
    let sources = adapter.discover()?;
    let found = sources
        .into_iter()
        .filter(|source| source.id.starts_with(thread))
        .min_by_key(|source| source.id.len());
    found.with_context(|| format!("no thread {thread}"))
}

fn list(adapter: &dyn Adapter) -> Result<()> {
    let mut sources = adapter.discover()?;
    sources.sort_by_key(|source| std::cmp::Reverse(source.modified));
    let rows: Vec<_> = sources
        .par_iter()
        .map(|source| {
            let transcript = adapter.load(source, LoadOptions::default())?;
            Ok((source, Summary::of(&transcript)))
        })
        .collect::<Result<_>>()?;
    for (source, summary) in rows.iter().filter(|(source, _)| source.parent.is_none()) {
        let title = source.title.as_ref().or(summary.head.title.as_ref());
        println!(
            "{}  {:>9} KB  {:>3} prompts  {:>5} tools  {}{}{}  {:?}",
            source.id,
            source.bytes >> 10,
            summary.prompts,
            summary.tools,
            if source.live { "[live] " } else { "" },
            if source.archived { "[archived] " } else { "" },
            title.unwrap_or(&summary.preview),
            summary.head,
        );
        for (child, summary) in rows
            .iter()
            .filter(|(child, _)| child.parent.is_some() && child.session == source.id)
        {
            println!(
                "    {} <- {}  {:?}  {} tools",
                child.id,
                child.parent.as_deref().unwrap_or_default(),
                child.agent,
                summary.tools
            );
        }
    }
    Ok(())
}

fn show(adapter: &dyn Adapter, thread: &str) -> Result<()> {
    let source = find(adapter, thread)?;
    let transcript = adapter.load(&source, LoadOptions::default())?;
    println!("{:#?}", transcript.head);
    for (index, item) in transcript.items.iter().enumerate() {
        let line = |text: &str| hh_core::text::one_line(text, 140);
        let text = match &item.body {
            Body::Prompt(prompt) => format!(
                "PROMPT {:?} {} image(s)  {}",
                prompt.author,
                prompt.images.len(),
                line(&prompt.text)
            ),
            Body::Reply { text } => format!("REPLY  {}", line(text)),
            Body::Thinking { text, ms } => format!("  think {ms:?} {}", line(text)),
            Body::Tool(call) => format!(
                "  {:?} {} {:?} {:?}ms {:?} | {} | {} | {}",
                call.kind,
                call.name,
                call.status,
                call.ms,
                call.delta,
                call.title,
                call.subtitle.as_deref().unwrap_or_default(),
                call.child.as_deref().unwrap_or_default()
            ),
            Body::Notice(notice) => format!("  -- {:?} {}", notice.kind, notice.text),
        };
        println!(
            "{index:>5}{} {text}",
            if item.superseded { "~" } else { " " }
        );
    }
    Ok(())
}

fn detail(adapter: &dyn Adapter, thread: &str, index: usize) -> Result<()> {
    let source = find(adapter, thread)?;
    let transcript = adapter.load(&source, LoadOptions::default())?;
    let item = transcript.items.get(index).context("no such item")?;
    for block in adapter.detail(&source, item)? {
        match block {
            Block::Diff(diff) => {
                println!("--- diff {:?} {}", diff.change, diff.path);
                for hunk in diff.hunks {
                    println!(
                        "@@ -{} +{}\n{}",
                        hunk.old_start,
                        hunk.new_start,
                        hunk.lines.join("\n")
                    );
                }
            }
            Block::Code { role, lang, text } => println!("--- code {role:?} {lang:?}\n{text}"),
            Block::Output { role, text } => println!("--- output {role:?}\n{text}"),
            Block::Markdown { role, text } => println!("--- markdown {role:?}\n{text}"),
            other => println!("--- {other:?}"),
        }
    }
    Ok(())
}

fn files(adapter: &dyn Adapter, session: &str) -> Result<()> {
    let session = find(adapter, session)?.session;
    let sources = adapter.discover()?;
    let threads: Vec<_> = sources
        .iter()
        .filter(|source| source.session == session)
        .collect();
    for path in adapter.footprint(&threads)? {
        println!("{}", path.display());
    }
    Ok(())
}

fn bench(adapter: &dyn Adapter) -> Result<()> {
    let started = Instant::now();
    let sources = adapter.discover()?;
    let bytes: u64 = sources.iter().map(|source| source.bytes).sum();
    println!(
        "discover   {:>8.1?}  {} threads, {} MB",
        started.elapsed(),
        sources.len(),
        bytes >> 20
    );

    let started = Instant::now();
    let counts = sources
        .par_iter()
        .map(|source| {
            let transcript = adapter.load(source, LoadOptions { tool_text: true })?;
            let text = transcript.items.iter().map(|item| match &item.body {
                Body::Tool(call) => call.text.as_ref().map_or(0, String::len),
                Body::Reply { text } | Body::Thinking { text, .. } => text.len(),
                Body::Prompt(prompt) => prompt.text.len(),
                Body::Notice(notice) => notice.text.len(),
            });
            Ok((transcript.items.len(), text.sum::<usize>()))
        })
        .collect::<Result<Vec<_>>>()?;
    let elapsed = started.elapsed();
    println!(
        "index all  {elapsed:>8.1?}  {} items, {} MB of search text, {:.0} MB/s",
        counts.iter().map(|count| count.0).sum::<usize>(),
        counts.iter().map(|count| count.1).sum::<usize>() >> 20,
        bytes as f64 / 1e6 / elapsed.as_secs_f64()
    );

    if let Some(largest) = sources.iter().max_by_key(|source| source.bytes) {
        let load = || adapter.load(largest, LoadOptions::default());
        load()?;
        let started = Instant::now();
        let transcript = load()?;
        println!(
            "largest    {:>8.1?}  {} MB, {} items, {}",
            started.elapsed(),
            largest.bytes >> 20,
            transcript.items.len(),
            largest.id
        );
    }
    Ok(())
}

fn check(adapter: &dyn Adapter) -> Result<()> {
    let sources = adapter.discover()?;
    let failures: Vec<String> = sources
        .par_iter()
        .flat_map_iter(|source| {
            let id = Path::new(&source.id).display();
            match adapter.load(source, LoadOptions { tool_text: true }) {
                Err(error) => vec![format!("{id}: {error:#}")],
                Ok(transcript) => transcript
                    .items
                    .iter()
                    .enumerate()
                    .filter_map(|(index, item)| {
                        let error = adapter.detail(source, item).err()?;
                        Some(format!("{id} item {index}: {error:#}"))
                    })
                    .collect(),
            }
        })
        .collect();
    println!("{} threads, {} failures", sources.len(), failures.len());
    for failure in failures.iter().take(40) {
        println!("{failure}");
    }
    Ok(())
}
