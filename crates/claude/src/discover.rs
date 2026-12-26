use std::collections::HashMap;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::DirEntry;
use std::fs::File;
use std::fs::{self};
use std::io::BufRead;
use std::io::BufReader;
use std::path::Path;
use std::path::PathBuf;
use std::time::UNIX_EPOCH;

use anyhow::ensure;
use hh_core::Agent;
use hh_core::Result;
use hh_core::Source;
use hh_core::disk;
use hh_core::process;
use rayon::prelude::*;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use walkdir::WalkDir;

/// Written next to a sub agent thread as `agent-<id>.meta.json`.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct AgentMeta {
    agent_type: Option<String>,
    description: Option<String>,
    tool_use_id: Option<String>,
}

pub fn sources(home: &Path) -> Result<Vec<Source>> {
    let projects = home.join("projects");
    if !projects.is_dir() {
        return Ok(Vec::new());
    }
    let live = live_sessions(home).unwrap_or_default();
    let projects: Vec<PathBuf> = entries(&projects).map(|entry| entry.path()).collect();
    let mut sources: Vec<Source> = projects
        .par_iter()
        .flat_map_iter(|project| entries(project).filter_map(|entry| thread(&entry)))
        .flat_map_iter(|main| {
            let mut threads = Vec::new();
            if main.parent.is_none() {
                threads = agents(&main);
            }
            threads.push(main);
            threads
        })
        .collect();

    let mains: HashSet<String> = sources
        .iter()
        .filter(|source| source.parent.is_none())
        .map(|source| source.id.clone())
        .collect();
    for source in &mut sources {
        if !mains.contains(&source.session) {
            source.session = source.id.clone();
            source.parent = None;
        }
        source.live = live.contains(&source.session);
    }
    Ok(sources)
}

/// A thread file directly in a project directory: a main thread, or a sub agent
/// in the layout of Claude Code 2.0.
fn thread(entry: &DirEntry) -> Option<Source> {
    let path = entry.path();
    if path.extension() != Some(OsStr::new("jsonl")) {
        return None;
    }
    // The id names folders as well, so it must not lead to another one.
    let stem = path.file_stem()?.to_str().filter(|stem| *stem != ".")?;
    let mut source = source(entry, stem.to_owned(), stem.to_owned())?;
    if stem.starts_with("agent-") {
        let session = first_session_id(&path)?;
        source.id = format!("{session}/{stem}");
        source.parent = Some(session.clone());
        source.session = session;
        source.agent = Some(Agent::default());
    } else {
        source.title = side_title(&path);
    }
    Some(source)
}

fn agents(main: &Source) -> Vec<Source> {
    let dir = main.path.with_extension("").join("subagents");
    if !dir.is_dir() {
        return Vec::new();
    }
    let files = WalkDir::new(dir).into_iter().flatten();
    files
        .filter_map(|entry| {
            let path = entry.path();
            let stem = path.file_stem()?.to_str()?;
            if path.extension() != Some(OsStr::new("jsonl")) || !stem.starts_with("agent-") {
                return None;
            }
            let meta: AgentMeta = read_json(&path.with_extension("meta.json")).unwrap_or_default();
            let (bytes, modified) = stamp(&entry.metadata().ok()?)?;
            Some(Source {
                id: agent_id(&main.id, stem.strip_prefix("agent-")?),
                session: main.id.clone(),
                parent: Some(main.id.clone()),
                path: path.to_owned(),
                bytes,
                modified,
                title: None,
                agent: Some(Agent {
                    kind: meta.agent_type,
                    task: meta.description,
                }),
                live: false,
                archived: false,
                base: None,
            })
        })
        .collect()
}

/// Thread id of a sub agent. Agent ids are only unique within their session.
pub fn agent_id(session: &str, agent: &str) -> String {
    format!("{session}/agent-{agent}")
}

/// Sub agents of a thread by the tool call that started them. Needed while a
/// call has no result yet that would name its agent.
pub fn agents_by_call(main: &Source) -> HashMap<String, String> {
    let dir = main.path.with_extension("").join("subagents");
    let files = WalkDir::new(dir).into_iter().flatten();
    files
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?;
            let agent = name.strip_prefix("agent-")?.strip_suffix(".meta.json")?;
            let meta: AgentMeta = read_json(entry.path())?;
            Some((meta.tool_use_id?, agent_id(&main.session, agent)))
        })
        .collect()
}

pub fn footprint(home: &Path, sources: &[&Source]) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for main in sources.iter().filter(|source| source.parent.is_none()) {
        let shared = ["file-history", "session-env", "tasks"];
        let dirs = shared.map(|name| home.join(name).join(&main.id));
        let dirs = dirs.into_iter().chain([main.path.with_extension("")]);
        paths.extend(dirs.filter(|path| path.is_dir()));

        let debug = home.join("debug").join(format!("{}.txt", main.id));
        let files = [main.path.clone(), debug];
        paths.extend(files.into_iter().filter(|path| path.is_file()));

        let todos = entries(&home.join("todos"));
        let own = todos.filter(|entry| {
            let name = entry.file_name();
            name.to_str().is_some_and(|name| is_todo_of(name, &main.id))
        });
        paths.extend(own.map(|entry| entry.path()));
    }
    let own_dirs = paths.clone();
    let agents = sources
        .iter()
        .filter(|source| source.parent.is_some())
        .map(|source| &source.path);
    paths.extend(
        agents
            .filter(|path| path.is_file() && !own_dirs.iter().any(|dir| path.starts_with(dir)))
            .cloned(),
    );
    let relative = paths
        .into_iter()
        .filter_map(|path| Some(path.strip_prefix(home).ok()?.to_owned()));
    Ok(relative.collect())
}

/// `<session>.json` or `<session>-agent-<agent>.json`.
fn is_todo_of(name: &str, session: &str) -> bool {
    let rest = name.strip_prefix(session);
    let owner = rest.and_then(|rest| rest.strip_suffix(".json"));
    owner.is_some_and(|agent| agent.is_empty() || agent.starts_with("-agent-"))
}

/// Sessions opened by a running Claude Code process. Each process keeps
/// `sessions/<pid>.json` and may leave it behind when it is killed.
pub fn live_sessions(home: &Path) -> Result<HashSet<String>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Running {
        pid: u32,
        session_id: String,
    }
    let mut live = HashSet::new();
    for entry in disk::entries(&home.join("sessions"))? {
        let path = entry.path();
        if path.extension() != Some(OsStr::new("json")) {
            continue;
        }
        match read_json::<Running>(&path) {
            Some(running) if process::is_alive(running.pid) => {
                live.insert(running.session_id);
            }
            Some(_) => {}
            // The file is just being written, or cannot be read.
            None => {
                let pid = path.file_stem().and_then(OsStr::to_str);
                let pid = pid.and_then(|pid| pid.parse().ok());
                ensure!(
                    !pid.is_some_and(process::is_alive),
                    "cannot tell which session is open in {}",
                    path.display()
                );
            }
        }
    }
    Ok(live)
}

fn side_title(main: &Path) -> Option<String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Title {
        custom_title: String,
    }
    let title: Title = read_json(&main.with_extension("").join("custom-title.json"))?;
    Some(title.custom_title)
}

fn first_session_id(path: &Path) -> Option<String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Line {
        session_id: String,
    }
    let mut line = String::new();
    BufReader::new(File::open(path).ok()?)
        .read_line(&mut line)
        .ok()?;
    Some(serde_json::from_str::<Line>(&line).ok()?.session_id)
}

fn source(entry: &DirEntry, id: String, session: String) -> Option<Source> {
    let (bytes, modified) = stamp(&entry.metadata().ok()?)?;
    Some(Source {
        id,
        session,
        parent: None,
        path: entry.path(),
        bytes,
        modified,
        title: None,
        agent: None,
        live: false,
        archived: false,
        base: None,
    })
}

fn stamp(metadata: &fs::Metadata) -> Option<(u64, i64)> {
    let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    metadata
        .is_file()
        .then_some((metadata.len(), modified.as_millis() as i64))
}

fn entries(dir: &Path) -> impl Iterator<Item = DirEntry> + use<> {
    fs::read_dir(dir).into_iter().flatten().flatten()
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}
