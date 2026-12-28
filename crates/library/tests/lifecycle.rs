//! A session on its way through the shelves, on an invented Claude Code home.

use std::collections::BTreeMap;
use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::SystemTime;

use hh_claude::Claude;
use hh_core::Adapter;
use hh_core::BlobRef;
use hh_core::Block;
use hh_core::Eraser;
use hh_core::HarnessInfo;
use hh_core::Item;
use hh_core::LoadOptions;
use hh_core::Source;
use hh_core::Traces;
use hh_core::Transcript;
use hh_core::blob::Blob;
use hh_library::Download;
use hh_library::Library;
use hh_library::Outcome;
use hh_library::Refusal;
use hh_library::RelationKind;
use hh_library::Session;
use hh_library::Shelf;
use tempfile::TempDir;

const SESSION: &str = "11111111-2222-3333-4444-555555555555";

struct Fixture {
    folder: TempDir,
    library: Library,
}

impl Fixture {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let project = folder.path().join("home/projects/F--work-atlas");
        let agents = project.join(SESSION).join("subagents");
        fs::create_dir_all(&agents).unwrap();
        fs::write(project.join(format!("{SESSION}.jsonl")), main_thread()).unwrap();
        fs::write(agents.join("agent-a1.jsonl"), agent_thread()).unwrap();
        let meta = r#"{"agentType":"Explore","description":"Find the parser","toolUseId":"t2"}"#;
        fs::write(agents.join("agent-a1.meta.json"), meta).unwrap();
        fs::create_dir_all(folder.path().join("home/session-env").join(SESSION)).unwrap();
        // A second session that must never be touched.
        fs::write(project.join("other.jsonl"), agent_thread()).unwrap();
        let library = open(folder.path());
        library.refresh().unwrap();
        Self { folder, library }
    }

    fn home(&self) -> BTreeMap<String, (Vec<u8>, std::time::SystemTime)> {
        let home = self.folder.path().join("home");
        walk(&home)
            .into_iter()
            .map(|path| {
                let modified = fs::metadata(&path).unwrap().modified().unwrap();
                let name = path
                    .strip_prefix(&home)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                (name, (fs::read(&path).unwrap(), modified))
            })
            .collect()
    }

    fn session(&self) -> Session {
        let sessions = self.library.snapshot().sessions;
        sessions
            .into_iter()
            .find(|session| session.id == SESSION)
            .unwrap()
    }

    fn key(&self) -> [String; 1] {
        [self.session().key]
    }

    fn main_path(&self) -> PathBuf {
        let path = format!("home/projects/F--work-atlas/{SESSION}.jsonl");
        self.folder.path().join(path)
    }

    fn write_main(&self, content: &str) {
        fs::write(self.main_path(), content).unwrap();
    }

    fn branch(&self, name: &str, origin: &str) -> PathBuf {
        let path = self.main_path().with_file_name(format!("{name}.jsonl"));
        let message = serde_json::json!({
            "type": "user", "uuid": "copy", "message": {"content": "Check the map"},
            "forkedFrom": {"sessionId": origin, "messageUuid": "original"}
        });
        fs::write(&path, message.to_string()).unwrap();
        path
    }

    /// Another library over the same folders.
    fn with(&self, adapter: Hooked) -> Library {
        let folder = self.folder.path();
        let library = Library::open(
            vec![Arc::new(adapter)],
            &folder.join("data"),
            &folder.join("cache"),
        );
        library.refresh().unwrap();
        library
    }

    /// Put a copy of the session into the trash, while its harness has it too.
    fn add_copy_to_trash(&self) {
        let trash = self.folder.path().join("data/vault/trash");
        fs::create_dir_all(&trash).unwrap();
        let outcome = self.library.back_up(&self.key(), &trash, |_| {}).unwrap();
        assert_eq!(outcome[0].error, None);
        let backup = walk(&trash).remove(0);
        fs::rename(backup, trash.join(format!("claude-{SESSION}.tar.zst"))).unwrap();
        self.library.refresh().unwrap();
    }

    fn packs(&self) -> Vec<PathBuf> {
        let mut packs = walk(&self.folder.path().join("data/vault"));
        packs.retain(|path| !path.ends_with("lock"));
        packs
    }
}

fn open(folder: &Path) -> Library {
    let claude = Claude::new(folder.join("home"));
    Library::open(
        vec![Arc::new(claude)],
        &folder.join("data"),
        &folder.join("cache"),
    )
}

fn walk(folder: &Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        if entry.path().is_dir() {
            files.extend(walk(&entry.path()));
        } else {
            files.push(entry.path());
        }
    }
    files
}

fn line(kind: &str, id: u32, content: &str) -> String {
    let parent = if id == 1 {
        "null".into()
    } else {
        format!("\"u{}\"", id - 1)
    };
    format!(
        r#"{{"parentUuid":{parent},"isSidechain":false,"type":"{kind}","message":{{"role":"{kind}","model":"claude-opus-5-6","id":"m{id}","content":{content},"usage":{{"input_tokens":10,"output_tokens":5}}}},"uuid":"u{id}","timestamp":"2026-12-01T10:00:0{id}.000Z","cwd":"F:\\work\\atlas","sessionId":"{SESSION}","version":"2.1.358"}}"#
    )
}

fn main_thread() -> String {
    [
        line("user", 1, r#""重构 parser 模块""#),
        line("assistant", 2, r#"[{"type":"tool_use","id":"t2","name":"Agent","input":{"description":"Find the parser","prompt":"Look for it"}}]"#),
        line("user", 3, r#"[{"type":"tool_result","tool_use_id":"t2","content":"src/parser.rs"}]"#),
        line("assistant", 4, r#"[{"type":"text","text":"The parser is in `src/parser.rs`."}]"#),
    ]
    .join("\n")
}

fn agent_thread() -> String {
    [
        line("user", 1, r#""Look for it""#),
        line("assistant", 2, r#"[{"type":"text","text":"Found."}]"#),
    ]
    .join("\n")
}

#[test]
fn lists_a_session_with_its_agents() {
    let fixture = Fixture::new();
    let session = fixture.session();
    assert_eq!(session.title, "重构 parser 模块");
    assert_eq!((session.agents, session.prompts, session.tools), (1, 1, 1));
    assert_eq!(session.project, "F:\\work\\atlas");
    assert_eq!((session.usage.input, session.usage.output), (30, 15));

    let view = fixture.library.thread(&session.key, None).unwrap();
    assert_eq!(view.agents[0].task, "Find the parser");
    let agent = &view.agents[0].thread;
    let view = fixture.library.thread(&session.key, Some(agent)).unwrap();
    assert_eq!(view.parents[0].thread, SESSION);
}

#[test]
fn restoring_leaves_the_home_as_it_was() {
    let fixture = Fixture::new();
    let before = fixture.home();
    let stored = fixture.library.discard(&fixture.key(), |_| {}).unwrap();
    assert_eq!(stored[0].error, None);
    assert_eq!(
        fixture.home().keys().collect::<Vec<_>>(),
        ["projects\\F--work-atlas\\other.jsonl"]
            .map(|path| path.replace('\\', std::path::MAIN_SEPARATOR_STR))
            .iter()
            .collect::<Vec<_>>()
    );

    let session = fixture.session();
    assert_eq!((session.shelf, session.agents), (Shelf::Trash, 1));
    let view = fixture.library.thread(&session.key, None).unwrap();
    assert_eq!(view.items.len(), 3);
    assert!(
        !fixture
            .library
            .detail(&session.key, SESSION, 1, false)
            .unwrap()
            .is_empty()
    );

    let restored = fixture.library.restore(&fixture.key(), |_| {}).unwrap();
    assert_eq!(restored[0].error, None);
    assert_eq!(fixture.home(), before);
    assert_eq!(fixture.session().shelf, Shelf::Active);
}

#[test]
fn deleting_goes_through_the_trash() {
    let fixture = Fixture::new();
    let refused = fixture.library.delete(&fixture.key(), |_| {}).unwrap();
    assert!(refused[0].error.is_some());
    assert_eq!(fixture.home().len(), 4);

    fixture.library.discard(&fixture.key(), |_| {}).unwrap();
    let trashed = |age: Option<Duration>| {
        if let Some(age) = age {
            let pack = fs::File::options()
                .write(true)
                .open(&fixture.packs()[0])
                .unwrap();
            pack.set_modified(SystemTime::now() - age).unwrap();
        }
        let library = open(fixture.folder.path());
        library.refresh().unwrap();
        library.empty_expired().unwrap();
        library.snapshot().sessions.len()
    };
    let day = Duration::from_secs(24 * 60 * 60);
    assert_eq!(trashed(Some(400 * day)), 2);
    fixture.library.set_keep_days(Some(30)).unwrap();
    assert_eq!(trashed(Some(29 * day)), 2);
    let deleted = fixture.library.delete(&fixture.key(), |_| {}).unwrap();
    assert_eq!(deleted[0].error, None);

    let key = ["active:claude:other".to_owned()];
    fixture.library.discard(&key, |_| {}).unwrap();
    assert_eq!(trashed(Some(31 * day)), 0);
    fixture.library.refresh().unwrap();
    let sessions = fixture.library.snapshot().sessions;
    assert!(sessions.iter().all(|session| session.id != SESSION));
}

#[test]
fn a_backup_can_be_imported_elsewhere() {
    let fixture = Fixture::new();
    let folder = tempfile::tempdir().unwrap();
    let outcome = fixture
        .library
        .back_up(&fixture.key(), folder.path(), |_| {})
        .unwrap();
    assert_eq!(outcome[0].error, None);
    assert_eq!(fixture.session().shelf, Shelf::Active);
    let backup = walk(folder.path());
    assert_eq!(backup.len(), 1);

    let other = tempfile::tempdir().unwrap();
    let library = open(other.path());
    assert_eq!(library.import(&backup).unwrap()[0].error, None);
    let sessions = library.snapshot().sessions;
    assert_eq!((sessions.len(), sessions[0].shelf), (1, Shelf::Active));
    let keys = [sessions[0].key.clone()];
    assert_eq!(library.search("parser", None, &keys).unwrap().len(), 1);
    let again = library.back_up(&keys, folder.path(), |_| {}).unwrap();
    assert_eq!((&again[0].error, walk(folder.path()).len()), (&None, 1));

    // One that is there already is accepted, but never replaced.
    let main = format!("home/projects/F--work-atlas/{SESSION}.jsonl");
    assert_eq!(library.import(&backup).unwrap()[0].error, None);
    fs::write(other.path().join(&main), main_thread() + "\n").unwrap();
    let refused = library.import(&backup).unwrap();
    assert_eq!(refused[0].refusal, Some(Refusal::Taken));
    assert_eq!(library.snapshot().sessions.len(), 1);
    let content = fs::read_to_string(other.path().join(&main)).unwrap();
    assert_eq!(content, main_thread() + "\n");
}

#[test]
fn packs_of_the_former_archive_are_in_the_trash() {
    let fixture = Fixture::new();
    let library = &fixture.library;
    library.discard(&fixture.key(), |_| {}).unwrap();
    let vault = fixture.folder.path().join("data/vault");
    fs::rename(vault.join("trash"), vault.join("archive")).unwrap();

    // It was kept without a limit so far.
    let name = format!("claude-{SESSION}.tar.zst");
    let archived = vault.join("archive").join(&name);
    let pack = fs::File::options().write(true).open(&archived).unwrap();
    let year = Duration::from_secs(365 * 24 * 60 * 60);
    pack.set_modified(SystemTime::now() - year).unwrap();
    drop(pack);
    library.set_keep_days(Some(30)).unwrap();
    let library = open(fixture.folder.path());
    library.refresh().unwrap();
    library.empty_expired().unwrap();

    // Another copy of the same session takes the place of this one. Until then it
    // may need others.
    fs::create_dir(vault.join("archive")).unwrap();
    fs::copy(vault.join("trash").join(name), &archived).unwrap();
    let other = ["active:claude:other".to_owned()];
    library.discard(&other, |_| {}).unwrap();
    let delete = |key: &str| library.delete(&[key.into()], |_| {}).unwrap().remove(0);
    let error = delete("trash:claude:other").error.unwrap();
    assert!(error.contains("another copy"));
    let trashed = [format!("trash:claude:{SESSION}")];
    assert_eq!(delete(&trashed[0]).error, None);
    assert_eq!(delete("trash:claude:other").error, None);
    let outcome = library.restore(&trashed, |_| {}).unwrap();
    assert_eq!(outcome[0].error, None);
    assert!(!vault.join("archive").exists());
}

#[test]
fn a_backup_of_a_newer_state_is_kept_next_to_the_old_one() {
    let fixture = Fixture::new();
    let folder = tempfile::tempdir().unwrap();
    let back_up = || {
        let outcome = fixture
            .library
            .back_up(&fixture.key(), folder.path(), |_| {});
        assert_eq!(outcome.unwrap()[0].error, None);
        walk(folder.path()).len()
    };
    assert_eq!((back_up(), back_up()), (1, 1));
    fixture.write_main(&(main_thread() + "\n"));
    assert_eq!((back_up(), back_up()), (2, 2));
}

#[test]
fn an_old_session_is_not_deleted_by_the_harness_after_it_is_back() {
    let fixture = Fixture::new();
    let day = Duration::from_secs(24 * 60 * 60);
    let age_after = |age: Duration| {
        let path = fixture.main_path();
        let file = fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() - age).unwrap();
        drop(file);
        let library = &fixture.library;
        let stored = library.discard(&fixture.key(), |_| {});
        assert_eq!(stored.unwrap()[0].error, None);
        let restored = library.restore(&fixture.key(), |_| {});
        assert_eq!(restored.unwrap()[0].error, None);
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        modified.elapsed().unwrap_or_default().as_secs() / day.as_secs()
    };
    assert_eq!((age_after(10 * day), age_after(40 * day)), (10, 0));
}

#[test]
fn a_cache_that_cannot_be_written_stops_nothing() {
    let fixture = Fixture::new();
    let index = fixture.folder.path().join("cache/index.json");
    fs::remove_file(&index).unwrap();
    fs::create_dir(&index).unwrap();
    fixture.write_main(&(main_thread() + "\n"));
    let library = &fixture.library;
    let outcome = library.discard(&fixture.key(), |_| {}).unwrap();
    assert_eq!(outcome[0].error, None);
    assert!(!library.snapshot().stats.problems.is_empty());
    let outcome = library.delete(&fixture.key(), |_| {}).unwrap();
    assert_eq!(outcome[0].error, None);
}

#[test]
fn nothing_is_deleted_while_a_pack_cannot_be_read() {
    let fixture = Fixture::new();
    let library = &fixture.library;
    library.discard(&fixture.key(), |_| {}).unwrap();
    let trash = fixture.folder.path().join("data/vault/trash");
    fs::write(trash.join("claude-other.tar.zst"), "damaged").unwrap();
    let outcome = library.delete(&fixture.key(), |_| {}).unwrap();
    assert!(outcome[0].error.as_ref().unwrap().contains("claude-other"));
}

#[test]
fn nothing_is_deleted_while_a_harness_cannot_be_read() {
    let fixture = Fixture::new();
    let library = &fixture.library;
    library.discard(&fixture.key(), |_| {}).unwrap();
    let projects = fixture.folder.path().join("home/projects");
    fs::rename(&projects, projects.with_extension("away")).unwrap();
    fs::write(&projects, "").unwrap();
    let outcome = library.delete(&fixture.key(), |_| {}).unwrap();
    assert!(outcome[0].error.as_ref().unwrap().contains("Claude Code"));
    assert_eq!(fixture.packs().len(), 1);
}

#[test]
fn a_setting_that_cannot_be_saved_is_not_used() {
    let fixture = Fixture::new();
    let library = &fixture.library;
    library.set_keep_days(Some(7)).unwrap();
    fs::create_dir(fixture.folder.path().join("data/state.tmp")).unwrap();
    assert!(library.set_keep_days(None).is_err());
    assert_eq!(library.snapshot().keep_days, Some(7));
}

/// Where files wait while a session leaves its harness.
fn transit(folder: &Path) -> PathBuf {
    folder.join(format!(
        "home/.harness-history/leaving/trash/claude-{SESSION}.tar.zst/home"
    ))
}

#[test]
fn an_interrupted_move_is_undone_or_finished_at_the_next_start() {
    let fixture = Fixture::new();
    let folder = fixture.folder.path();
    let before = fixture.home();
    let project = "projects/F--work-atlas";
    let leave = || {
        let transit = transit(folder).join(project);
        fs::create_dir_all(&transit).unwrap();
        let name = format!("{SESSION}.jsonl");
        let main = folder.join("home").join(project).join(&name);
        fs::rename(main, transit.join(name)).unwrap();
    };

    leave();
    assert_ne!(fixture.home(), before);
    open(folder);
    assert_eq!(fixture.home(), before);
    assert!(!folder.join("home/.harness-history").exists());

    // Once the pack is in the trash, the originals are not needed any more.
    fixture.add_copy_to_trash();
    leave();
    let library = open(folder);
    assert!(!folder.join("home/.harness-history").exists());
    library.refresh().unwrap();
    let key = format!("trash:claude:{SESSION}");
    let outcome = library.restore(&[key], |_| {}).unwrap();
    assert_eq!(outcome[0].error, None);
    assert_eq!(fixture.home(), before);

    // Unless the pack is another version of the session, even one with the same
    // size and time, or is damaged.
    let path = fixture.main_path();
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    fixture.add_copy_to_trash();
    fixture.write_main(&main_thread().replace("Look for it", "Search it!!"));
    let file = fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(modified).unwrap();
    drop(file);
    let changed = fixture.home();
    leave();
    open(folder);
    assert_eq!(fixture.home(), changed);

    fixture.write_main(&main_thread());
    let file = fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(modified).unwrap();
    drop(file);
    let pack = fixture.packs().remove(0);
    let bytes = fs::read(&pack).unwrap();
    fs::write(&pack, &bytes[..bytes.len() - 4]).unwrap();
    leave();
    open(folder);
    assert_eq!(fixture.home(), before);
}

#[test]
fn an_interrupted_restore_is_finished_by_the_next_one() {
    let fixture = Fixture::new();
    let folder = fixture.folder.path();
    let library = &fixture.library;
    let before = fixture.home();
    let agent = format!("home/projects/F--work-atlas/{SESSION}/subagents/agent-a1.jsonl");
    for present in [folder.join(agent), fixture.main_path()] {
        let content = fs::read(&present).unwrap();
        let modified = fs::metadata(&present).unwrap().modified().unwrap();
        library.discard(&fixture.key(), |_| {}).unwrap();
        fs::create_dir_all(present.parent().unwrap()).unwrap();
        fs::write(&present, content).unwrap();
        let file = fs::File::options().write(true).open(&present).unwrap();
        file.set_modified(modified).unwrap();
        drop(file);
        let key = [format!("trash:claude:{SESSION}")];
        let outcome = library.restore(&key, |_| {}).unwrap();
        assert_eq!(outcome[0].error, None);
        assert_eq!(fixture.home(), before);
        assert_eq!(fixture.packs(), Vec::<PathBuf>::new());
    }
}

#[test]
fn a_session_is_not_mixed_with_another_copy_of_it() {
    let fixture = Fixture::new();
    let library = &fixture.library;
    fixture.add_copy_to_trash();
    fixture.write_main(&(main_thread() + "\n"));
    let before = fixture.home();
    let refusal = |outcomes: Vec<Outcome>| outcomes[0].refusal;
    let active = [format!("active:claude:{SESSION}")];
    let trashed = [format!("trash:claude:{SESSION}")];
    let taken = Some(Refusal::Taken);
    assert_eq!(refusal(library.discard(&active, |_| {}).unwrap()), taken);
    assert_eq!(refusal(library.restore(&trashed, |_| {}).unwrap()), taken);
    assert_eq!(fixture.home(), before);
    assert_eq!(library.snapshot().sessions.len(), 3);
}

#[test]
fn a_file_in_use_keeps_the_whole_session_in_place() {
    let fixture = Fixture::new();
    let before = fixture.home();
    let calls = AtomicU32::new(0);
    // The session is opened between the first look and the move.
    let library = fixture.with(Hooked {
        live: Box::new(move || calls.fetch_add(1, Ordering::Relaxed) > 0),
        ..Hooked::over(fixture.folder.path())
    });
    let outcome = library.discard(&fixture.key(), |_| {}).unwrap();
    assert_eq!(outcome[0].refusal, Some(Refusal::InUse));
    assert_eq!(fixture.home(), before);
    assert_eq!(fixture.packs(), Vec::<PathBuf>::new());

    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let agent = format!("home/projects/F--work-atlas/{SESSION}/subagents/agent-a1.jsonl");
        let path = fixture.folder.path().join(agent);
        // One that others may only read, and one that could be moved while it is
        // written.
        for share in [1, 7] {
            let file = fs::File::options()
                .append(true)
                .share_mode(share)
                .open(&path);
            let outcome = fixture.library.discard(&fixture.key(), |_| {}).unwrap();
            assert!(outcome[0].error.is_some());
            drop(file.unwrap());
            assert_eq!(fixture.home(), before);
            assert_eq!(fixture.packs(), Vec::<PathBuf>::new());
        }
    }
}

#[cfg(windows)]
fn junction(link: &Path, target: &Path) {
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        // `mklink` does not accept forward slashes.
        .args([link, target].map(|path| path.to_string_lossy().replace('/', "\\")))
        .output()
        .unwrap();
    assert!(status.status.success());
}

#[cfg(windows)]
#[test]
fn files_behind_a_junction_stay() {
    let fixture = Fixture::new();
    let folder = fixture.folder.path();
    let project = folder.join("home/projects/F--work-atlas");
    fs::rename(&project, folder.join("elsewhere")).unwrap();
    junction(&project, &folder.join("elsewhere"));
    let before = fixture.home();
    let outcome = fixture.library.discard(&fixture.key(), |_| {}).unwrap();
    assert!(outcome[0].error.as_ref().unwrap().contains("is a link"));
    assert_eq!(fixture.home(), before);

    fs::remove_dir(&project).unwrap();
    fs::rename(folder.join("elsewhere"), &project).unwrap();
    fs::rename(project.join(SESSION), folder.join("agents")).unwrap();
    junction(&project.join(SESSION), &folder.join("agents"));
    let outcome = fixture.library.discard(&fixture.key(), |_| {}).unwrap();
    assert!(outcome[0].error.as_ref().unwrap().contains("is a link"));
    assert_eq!(fixture.home(), before);

    let other = folder.join("other");
    fs::create_dir_all(other.join("arriving")).unwrap();
    fs::write(other.join("arriving/unrelated"), "").unwrap();
    junction(&folder.join("home/.harness-history"), &other);
    open(folder);
    assert!(other.join("arriving/unrelated").exists());
}

/// A pack with a changed manifest, and with one more file.
fn repack(
    pack: &[u8],
    change: impl FnOnce(&mut serde_json::Value),
    extra: Option<&str>,
) -> Vec<u8> {
    let mut old = tar::Archive::new(zstd::Decoder::new(pack).unwrap());
    let mut new = tar::Builder::new(Vec::new());
    let mut append = |path: &str, content: &[u8]| {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        new.append_data(&mut header, path, content).unwrap();
    };
    let mut change = Some(change);
    for entry in old.entries().unwrap() {
        let mut entry = entry.unwrap();
        let path = entry.path().unwrap().to_string_lossy().into_owned();
        let mut content = Vec::new();
        entry.read_to_end(&mut content).unwrap();
        if path == "manifest.json" {
            let mut manifest = serde_json::from_slice(&content).unwrap();
            change.take().unwrap()(&mut manifest);
            content = serde_json::to_vec(&manifest).unwrap();
        }
        append(&path, &content);
    }
    if let Some(name) = extra {
        append(&format!("home/{name}"), b"{}");
    }
    zstd::encode_all(&new.into_inner().unwrap()[..], 3).unwrap()
}

#[test]
fn refuses_packs_that_are_not_in_order() {
    let fixture = Fixture::new();
    let folder = tempfile::tempdir().unwrap();
    fixture
        .library
        .back_up(&fixture.key(), folder.path(), |_| {})
        .unwrap();
    let backup = walk(folder.path()).remove(0);
    let bytes = fs::read(&backup).unwrap();
    let cut = folder.path().join("cut.tar.zst");
    fs::write(&cut, &bytes[..bytes.len() - 4]).unwrap();

    // Adds a file to the pack, and to its manifest when `listed` is set.
    let plant = |name: &str, listed: bool| {
        let path = folder.path().join(format!("{listed}.tar.zst"));
        let file = serde_json::json!({ "path": name, "bytes": 2, "modified": 0 });
        let forge = |manifest: &mut serde_json::Value| {
            if listed {
                manifest["files"].as_array_mut().unwrap().push(file);
            }
        };
        fs::write(&path, repack(&bytes, forge, Some(name))).unwrap();
        path
    };

    let other = tempfile::tempdir().unwrap();
    let library = open(other.path());
    let broken = [
        cut,
        plant("settings.json", false),
        plant("settings.json", true),
    ];
    for outcome in library.import(&broken).unwrap() {
        assert!(outcome.error.is_some(), "{}", outcome.key);
    }
    assert_eq!(library.snapshot().sessions.len(), 0);
    assert_eq!(library.import(&[backup]).unwrap()[0].error, None);
}

#[test]
fn a_deleted_session_leaves_nothing_in_the_cache() {
    let fixture = Fixture::new();
    let library = &fixture.library;
    let holds_text = || {
        let files = walk(fixture.folder.path());
        files.iter().any(|path| {
            let bytes = fs::read(path).unwrap();
            let text = String::from_utf8_lossy(&bytes);
            text.contains("重构 parser") && !path.ends_with("state.json")
        })
    };
    library.discard(&fixture.key(), |_| {}).unwrap();
    library.thread(&fixture.session().key, None).unwrap();
    assert!(holds_text());
    library.delete(&fixture.key(), |_| {}).unwrap();
    assert!(!holds_text());
}

#[test]
fn two_files_with_one_id_are_only_shown() {
    let fixture = Fixture::new();
    let projects = fixture.folder.path().join("home/projects");
    let name = format!("{SESSION}.jsonl");
    fs::create_dir(projects.join("F--copy")).unwrap();
    fs::copy(
        projects.join("F--work-atlas").join(&name),
        projects.join("F--copy").join(&name),
    )
    .unwrap();
    let before = fixture.home();
    let outcome = fixture.library.discard(&fixture.key(), |_| {}).unwrap();
    assert_eq!(outcome[0].refusal, Some(Refusal::Ambiguous));
    assert_eq!(fixture.home(), before);
    assert_eq!(fixture.session().agents, 1);
}

#[test]
fn restoring_never_overwrites() {
    let fixture = Fixture::new();
    fixture.library.discard(&fixture.key(), |_| {}).unwrap();
    let path = fixture
        .folder
        .path()
        .join(format!("home/projects/F--work-atlas/{SESSION}.jsonl"));
    fs::write(&path, "new").unwrap();
    let sessions = fixture.library.snapshot().sessions;
    let packed = sessions
        .iter()
        .find(|session| session.shelf == Shelf::Trash)
        .unwrap();
    let outcome = fixture
        .library
        .restore(std::slice::from_ref(&packed.key), |_| {})
        .unwrap();
    assert!(outcome[0].error.is_some());
    assert_eq!(fs::read_to_string(path).unwrap(), "new");
}

#[test]
fn a_session_in_use_stays_in_place() {
    let fixture = Fixture::new();
    let sessions = fixture.folder.path().join("home/sessions");
    fs::create_dir_all(&sessions).unwrap();
    let pid = std::process::id();
    let running = format!(r#"{{"pid":{pid},"sessionId":"{SESSION}"}}"#);
    fs::write(sessions.join(format!("{pid}.json")), running).unwrap();
    let outcome = fixture.library.discard(&fixture.key(), |_| {}).unwrap();
    assert_eq!(outcome[0].refusal, Some(Refusal::InUse));
    assert!(fixture.session().live);
}

/// Claude Code with session links and control over which sessions are live.
struct Hooked {
    claude: Claude,
    link: fn(&mut Source),
    /// Whether it has a program that deletes its records.
    traces: fn() -> Traces,
    live: Box<dyn Fn() -> bool + Send + Sync>,
}

impl Hooked {
    fn over(folder: &Path) -> Self {
        Self {
            claude: Claude::new(folder.join("home")),
            link: |_| {},
            traces: || Traces::None,
            live: Box::new(|| false),
        }
    }
}

impl Adapter for Hooked {
    fn info(&self) -> HarnessInfo {
        self.claude.info()
    }

    fn home(&self) -> &Path {
        self.claude.home()
    }

    fn at(&self, home: &Path) -> Arc<dyn Adapter> {
        self.claude.at(home)
    }

    fn watch_roots(&self) -> Vec<PathBuf> {
        self.claude.watch_roots()
    }

    fn discover(&self) -> hh_core::Result<Vec<Source>> {
        let mut sources = self.claude.discover()?;
        for source in &mut sources {
            (self.link)(source);
        }
        Ok(sources)
    }

    fn live(&self) -> hh_core::Result<HashSet<String>> {
        let sessions = [SESSION, "other"].map(String::from);
        Ok(sessions.into_iter().filter(|_| (self.live)()).collect())
    }

    fn load(&self, source: &Source, options: LoadOptions) -> hh_core::Result<Transcript> {
        self.claude.load(source, options)
    }

    fn detail(&self, source: &Source, item: &Item) -> hh_core::Result<Vec<Block>> {
        self.claude.detail(source, item)
    }

    fn blob(&self, source: &Source, blob: &BlobRef) -> hh_core::Result<Blob> {
        self.claude.blob(source, blob)
    }

    fn footprint(&self, sources: &[&Source]) -> hh_core::Result<Vec<PathBuf>> {
        self.claude.footprint(sources)
    }

    fn traces(&self) -> hh_core::Result<Traces> {
        Ok((self.traces)())
    }

    fn resume_command(&self, session: &str) -> Option<String> {
        self.claude.resume_command(session)
    }
}

fn link_fork(source: &mut Source) {
    if source.id == "other" {
        source.base = Some(SESSION.into());
    }
}

fn relations(library: &Library, key: &str) -> Vec<(String, RelationKind, bool)> {
    let sessions = library.snapshot().sessions;
    let session = sessions
        .into_iter()
        .find(|session| session.key == key)
        .unwrap();
    session
        .relations
        .into_iter()
        .map(|r| (r.key, r.kind, r.blocks))
        .collect()
}

#[test]
fn relations_separate_forks_from_file_dependencies() {
    use RelationKind::*;

    let fixture = Fixture::new();
    fixture.branch("other", SESSION);
    fixture.branch("copy", "other");
    fixture.branch("linked", "other");
    fs::write(
        fixture.main_path().with_file_name("reader.jsonl"),
        agent_thread(),
    )
    .unwrap();
    let library = fixture.with(Hooked {
        link: |source| match source.id.as_str() {
            "other" => link_fork(source),
            "copy" => {}
            "linked" => source.base = Some("other".into()),
            "reader" => source.base = Some(format!("{SESSION}/agent-a1")),
            _ => source.base = Some(SESSION.into()),
        },
        ..Hooked::over(fixture.folder.path())
    });
    let main = fixture.session().key;
    let middle = "active:claude:other";
    assert_eq!(
        relations(&library, middle),
        [
            (main.clone(), ForkedFrom, false),
            ("active:claude:linked".into(), Fork, true),
            ("active:claude:copy".into(), Fork, false),
        ]
    );
    assert_eq!(relations(&library, &main).len(), 2);
    assert_eq!(
        relations(&library, "active:claude:reader"),
        [(main, Base, false)]
    );
    assert_eq!(
        library
            .discard(&["active:claude:linked".into()], |_| {})
            .unwrap()[0]
            .error,
        None
    );
    assert!(
        relations(&library, middle)
            .iter()
            .all(|(_, _, blocks)| !blocks)
    );
    assert_eq!(
        library.discard(&[middle.into()], |_| {}).unwrap()[0].error,
        None
    );
    let packed = "trash:claude:other";
    assert_eq!(
        relations(&library, "active:claude:copy"),
        [(packed.into(), ForkedFrom, false)]
    );
    assert_eq!(
        relations(&library, packed)[1],
        ("trash:claude:linked".into(), Fork, true)
    );
    assert_eq!(
        library.delete(&[packed.into()], |_| {}).unwrap()[0].refusal,
        Some(Refusal::Needed)
    );
}

#[test]
fn a_claude_branch_keeps_its_history_when_its_source_is_deleted() {
    let fixture = Fixture::new();
    let library = &fixture.library;
    let path = fixture.branch("other", SESSION);
    let before = fs::read(&path).unwrap();
    library.refresh().unwrap();
    let child = "active:claude:other";
    assert_eq!(
        relations(library, &fixture.session().key),
        [(child.into(), RelationKind::Fork, false)]
    );
    let discarded = library.discard(&fixture.key(), |_| {}).unwrap();
    assert_eq!(discarded.len(), 1);
    assert_eq!(discarded[0].error, None);
    let deleted = library.delete(&fixture.key(), |_| {}).unwrap();
    assert_eq!(deleted.len(), 1);
    assert_eq!(deleted[0].error, None);
    assert_eq!(fs::read(path).unwrap(), before);
    assert!(relations(library, child).is_empty());
    assert_eq!(library.thread(child, None).unwrap().items.len(), 1);
}

#[test]
fn a_packed_claude_branch_gains_its_origin_on_the_first_refresh() {
    let fixture = Fixture::new();
    fixture.branch("other", SESSION);
    let key = "active:claude:other".to_owned();
    let outcomes = fixture.library.discard(&[key], |_| {}).unwrap();
    assert_eq!(outcomes[0].error, None);

    let pack = fixture.packs().remove(0);
    let old = repack(
        &fs::read(&pack).unwrap(),
        |manifest| {
            let head = &mut manifest["threads"][0]["summary"]["head"];
            assert_eq!(
                head.as_object_mut().unwrap().remove("forked_from"),
                Some(SESSION.into())
            );
        },
        None,
    );
    fs::write(&pack, old).unwrap();
    fs::remove_file(fixture.folder.path().join("cache/index.json")).unwrap();

    let library = open(fixture.folder.path());
    library.refresh().unwrap();
    assert_eq!(
        relations(&library, &fixture.session().key),
        [("trash:claude:other".into(), RelationKind::Fork, false)]
    );
    assert!(!library.refresh().unwrap());
}

#[test]
fn the_active_copy_supplies_the_files_of_a_fork() {
    let fixture = Fixture::new();
    fixture.add_copy_to_trash();
    let library = fixture.with(Hooked {
        link: link_fork,
        ..Hooked::over(fixture.folder.path())
    });
    let packed = format!("trash:claude:{SESSION}");
    assert_eq!(
        relations(&library, "active:claude:other"),
        [(fixture.session().key, RelationKind::Base, false)]
    );
    assert!(relations(&library, &packed).is_empty());
    assert_eq!(library.delete(&[packed], |_| {}).unwrap()[0].error, None);
    assert_eq!(
        library.discard(&fixture.key(), |_| {}).unwrap()[0].refusal,
        Some(Refusal::Needed)
    );
}

#[test]
fn a_session_leaves_and_returns_together_with_its_forks() {
    let fixture = Fixture::new();
    let before = fixture.home();
    let library = fixture.with(Hooked {
        link: link_fork,
        ..Hooked::over(fixture.folder.path())
    });
    let main = fixture.session().key;
    let discard = |keys: &[String]| library.discard(keys, |_| {}).unwrap();
    assert_eq!(
        discard(std::slice::from_ref(&main))[0].refusal,
        Some(Refusal::Needed)
    );

    // A backup of the fork is of no use without the main session.
    let folder = tempfile::tempdir().unwrap();
    let fork = "active:claude:other".to_owned();
    let outcome = library.back_up(std::slice::from_ref(&fork), folder.path(), |_| {});
    assert!(
        outcome
            .unwrap()
            .iter()
            .all(|outcome| outcome.error.is_none())
    );
    assert_eq!(walk(folder.path()).len(), 2);
    let alone = tempfile::tempdir().unwrap();
    let elsewhere = Library::open(
        vec![Arc::new(Hooked {
            link: link_fork,
            ..Hooked::over(alone.path())
        })],
        &alone.path().join("data"),
        &alone.path().join("cache"),
    );
    let mut backups = walk(folder.path());
    backups.retain(|path| path.to_string_lossy().contains("claude-other"));
    let outcome = elsewhere.import(&backups).unwrap();
    assert_eq!(outcome[0].refusal, Some(Refusal::Incomplete));
    assert_eq!(elsewhere.snapshot().sessions.len(), 0);
    let outcome = elsewhere.import(&walk(folder.path())).unwrap();
    assert!(outcome.iter().all(|outcome| outcome.error.is_none()));

    let stored = discard(&[main, fork.clone()]);
    assert!(stored.iter().all(|outcome| outcome.error.is_none()));
    assert_eq!(stored[0].key, fork);
    let restored = library
        .restore(&["trash:claude:other".into()], |_| {})
        .unwrap();
    assert!(restored.iter().all(|outcome| outcome.error.is_none()));
    assert_eq!(fixture.home(), before);

    // Something else removed the main session.
    fs::remove_file(fixture.main_path()).unwrap();
    discard(std::slice::from_ref(&fork));
    let restored = library
        .restore(&["trash:claude:other".into()], |_| {})
        .unwrap();
    assert_eq!(restored[0].error, None);
}

#[test]
fn searches_words_in_every_thread() {
    let fixture = Fixture::new();
    let keys = fixture.key();
    let found = fixture.library.search("PARSER", None, &keys).unwrap();
    assert!(found[0].in_title);
    assert_eq!(found[0].matches[0].item, 0);
    let agent = fixture.library.search("found.", None, &keys).unwrap();
    assert!(agent[0].matches[0].thread.ends_with("agent-a1"));
    assert_eq!(
        fixture
            .library
            .find(&keys[0], SESSION, "parser")
            .unwrap()
            .len(),
        3
    );
}

/// Deletes the main thread, as a harness would, or fails.
struct Program {
    works: bool,
}

impl Eraser for Program {
    fn erase(&mut self, home: &Path, threads: &[&str]) -> hh_core::Result<()> {
        assert!(threads.len() == 2 && !threads.contains(&"other"));
        assert_eq!(walk(home).len(), 3);
        let project = home.join("projects/F--work-atlas");
        let main = project.join(format!("{}.jsonl", threads[0]));
        assert!(main.exists() && project.join(threads[0]).join("subagents").exists());
        anyhow::ensure!(self.works, "the program failed");
        Ok(fs::remove_file(main)?)
    }
}

#[test]
fn the_harness_deletes_what_it_knows_about_a_session() {
    let fixture = Fixture::new();
    let with = |traces: fn() -> Traces| {
        fixture.with(Hooked {
            traces,
            ..Hooked::over(fixture.folder.path())
        })
    };
    let library = with(|| Traces::Erasable(Box::new(Program { works: false })));
    library.discard(&fixture.key(), |_| {}).unwrap();
    let trashed = [format!("trash:claude:{SESSION}")];
    let home = fixture.home();

    let outcome = library.delete(&trashed, |_| {}).unwrap().remove(0);
    assert!(outcome.error.unwrap().contains("the program failed"));
    assert_eq!((fixture.home(), fixture.packs().len()), (home.clone(), 1));

    // A manifest cannot make the harness delete another session.
    let pack = fixture.packs().remove(0);
    let forge = |manifest: &mut serde_json::Value| {
        let mut thread = manifest["threads"][0].clone();
        thread["source"]["id"] = "other".into();
        manifest["threads"].as_array_mut().unwrap().push(thread);
    };
    let forged = repack(&fs::read(&pack).unwrap(), forge, None);
    fs::write(&pack, forged).unwrap();
    let library = with(|| Traces::Erasable(Box::new(Program { works: true })));
    assert_eq!(library.snapshot().sessions.len(), 2);
    let outcome = library.delete(&trashed, |_| {}).unwrap().remove(0);
    assert_eq!((outcome.error, outcome.leftover), (None, false));
    assert_eq!((fixture.home(), fixture.packs().len()), (home, 0));
    let erasing = fixture.folder.path().join("cache/erasing");
    assert_eq!(walk(&erasing), Vec::<PathBuf>::new());
}

#[test]
fn records_of_a_session_that_the_harness_has_again_are_kept() {
    let fixture = Fixture::new();
    fixture.add_copy_to_trash();
    let before = fixture.home();
    let library = fixture.with(Hooked {
        traces: || panic!("not asked"),
        ..Hooked::over(fixture.folder.path())
    });
    let trashed = [format!("trash:claude:{SESSION}")];
    let outcome = library.delete(&trashed, |_| {}).unwrap().remove(0);
    assert_eq!((outcome.error, outcome.leftover), (None, false));
    assert_eq!((fixture.home(), fixture.packs().len()), (before, 0));

    let library = fixture.with(Hooked {
        traces: || Traces::OutOfReach,
        ..Hooked::over(fixture.folder.path())
    });
    library.discard(&fixture.key(), |_| {}).unwrap();
    let outcome = library.delete(&trashed, |_| {}).unwrap().remove(0);
    assert_eq!((outcome.error, outcome.leftover), (None, true));
    assert_eq!(fixture.packs().len(), 0);
}

#[test]
fn records_of_a_thread_that_another_session_has_too_are_kept() {
    static ASKED: AtomicU32 = AtomicU32::new(0);
    struct Counting;
    impl Eraser for Counting {
        fn erase(&mut self, _: &Path, _: &[&str]) -> hh_core::Result<()> {
            ASKED.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
    }

    let fixture = Fixture::new();
    let library = fixture.with(Hooked {
        traces: || Traces::Erasable(Box::new(Counting)),
        ..Hooked::over(fixture.folder.path())
    });
    let keys = |shelf: &str| [SESSION, "other"].map(|id| format!("{shelf}:claude:{id}"));
    library.discard(&keys("active"), |_| {}).unwrap();
    let mut packs = fixture.packs();
    packs.retain(|path| path.ends_with("claude-other.tar.zst"));
    let claim = |manifest: &mut serde_json::Value| {
        let mut thread = manifest["threads"][0].clone();
        thread["source"]["id"] = SESSION.into();
        thread["source"]["parent"] = "other".into();
        manifest["threads"].as_array_mut().unwrap().push(thread);
    };
    let claimed = repack(&fs::read(&packs[0]).unwrap(), claim, None);
    fs::write(&packs[0], claimed).unwrap();

    // The last one of them has nothing to share anymore.
    let outcomes = library.delete(&keys("trash"), |_| {}).unwrap();
    assert!(outcomes.iter().all(|outcome| outcome.error.is_none()));
    assert_eq!([outcomes[0].leftover, outcomes[1].leftover], [true, false]);
    assert_eq!(ASKED.load(Ordering::Relaxed), 1);
}

fn table() -> Download {
    let table = serde_json::json!({
        "claude-opus-5-6": { "input_cost_per_token": 2.0, "output_cost_per_token": 10.0 }
    });
    Download {
        etag: Some("one".into()),
        bytes: serde_json::to_vec(&table).unwrap(),
    }
}

#[test]
fn costs_are_estimated_only_when_the_user_wants_it() {
    let fixture = Fixture::new();
    let library = &fixture.library;
    // A download that comes too late is dropped.
    library.update_prices(Some(table())).unwrap();
    assert_eq!(library.snapshot().prices_at, None);
    library.set_estimates(true).unwrap();
    library.update_prices(Some(table())).unwrap();
    library.set_estimates(false).unwrap();
    for now in [false, true] {
        assert_eq!(library.prices_due(now), None);
    }
    let key = fixture.session().key;
    let view = library.thread(&key, None).unwrap();
    let costs = [fixture.session().cost, view.cost, view.agents[0].cost];
    assert_eq!(costs, [None; 3]);

    library.set_estimates(true).unwrap();
    assert_eq!(library.prices_due(false), None);
    assert_eq!(library.prices_due(true), Some(Some("one".into())));
    let view = library.thread(&key, None).unwrap();
    let agent = library.thread(&key, Some(&view.agents[0].thread)).unwrap();
    let costs = [
        fixture.session().cost,
        view.cost,
        view.agents[0].cost,
        agent.cost,
    ];
    // Two requests of the main thread and one of the agent, each 10 × 2 and
    // 5 × 10.
    let usd = costs.map(|cost| cost.unwrap().usd);
    assert_eq!(usd, [210.0, 140.0, 70.0, 70.0]);
}

#[test]
fn prices_are_looked_up_at_once_when_there_are_none() {
    let fixture = Fixture::new();
    fixture.library.set_estimates(true).unwrap();
    assert_eq!(fixture.library.prices_due(false), Some(None));
    assert_eq!(fixture.session().cost, None);
    assert_eq!(fixture.library.snapshot().prices_at, None);
}

/// Costs of a session in the trash that an app without estimates has put there,
/// at the first and at the second start.
fn costs_of_an_old_pack(change: impl FnOnce(&mut Vec<serde_json::Value>)) -> [(f64, bool); 2] {
    let fixture = Fixture::new();
    fixture.library.set_estimates(true).unwrap();
    fixture.library.update_prices(Some(table())).unwrap();
    fixture.library.discard(&fixture.key(), |_| {}).unwrap();
    let path = fixture.packs().remove(0);
    let old = repack(
        &fs::read(&path).unwrap(),
        |manifest| {
            let threads = manifest["threads"].as_array_mut().unwrap();
            for thread in &mut *threads {
                let summary = thread["summary"].as_object_mut().unwrap();
                assert!(summary.remove("spending").is_some());
            }
            change(threads);
        },
        None,
    );
    fs::write(&path, old).unwrap();
    fs::remove_file(fixture.folder.path().join("cache/index.json")).unwrap();

    [(); 2].map(|()| {
        let library = open(fixture.folder.path());
        library.refresh().unwrap();
        let sessions = library.snapshot().sessions;
        let session = sessions.iter().find(|session| session.id == SESSION);
        let cost = session.unwrap().cost.unwrap();
        (cost.usd, cost.is_partial)
    })
}

#[test]
fn a_pack_of_an_older_app_has_a_cost_too() {
    assert_eq!(costs_of_an_old_pack(|_| {}), [(210.0, false); 2]);
    let costs = costs_of_an_old_pack(|threads| {
        let mut gone = threads[1].clone();
        gone["source"]["id"] = format!("{SESSION}/agent-gone").into();
        threads.insert(0, gone);
    });
    assert_eq!(costs, [(210.0, true); 2]);
}

#[test]
fn multiple_homes_of_one_harness_stay_separate() {
    let folder = tempfile::tempdir().unwrap();
    let home_a = folder.path().join("home-a");
    let home_b = folder.path().join("home-b");
    let proj_a = home_a.join("projects/F--work-a");
    let proj_b = home_b.join("projects/F--work-b");
    fs::create_dir_all(&proj_a).unwrap();
    fs::create_dir_all(&proj_b).unwrap();
    fs::write(proj_a.join("alpha.jsonl"), agent_thread()).unwrap();
    fs::write(proj_b.join("beta.jsonl"), agent_thread()).unwrap();

    let library = Library::open(
        vec![
            Arc::new(Claude::new(home_a.clone())),
            Arc::new(Claude::new(home_b.clone())),
        ],
        &folder.path().join("data"),
        &folder.path().join("cache"),
    );
    library.refresh().unwrap();

    let snap = library.snapshot();
    assert_eq!(snap.harnesses.len(), 1);
    assert_eq!(snap.harnesses[0].id, "claude");
    assert_eq!(snap.sessions.len(), 2);

    // Discarding and restoring a session from the second home puts it back in
    // the second home, not the first.
    let beta = ["active:claude:beta".to_owned()];
    assert_eq!(library.discard(&beta, |_| {}).unwrap()[0].error, None);
    assert!(!proj_b.join("beta.jsonl").exists());
    let trashed = ["trash:claude:beta".to_owned()];
    assert_eq!(library.restore(&trashed, |_| {}).unwrap()[0].error, None);
    assert!(proj_b.join("beta.jsonl").exists());
    assert!(!proj_a.join("beta.jsonl").exists());

    // Restoring to home-b while home-a already holds the same session id is
    // refused cleanly as Taken.
    assert_eq!(library.discard(&beta, |_| {}).unwrap()[0].error, None);
    fs::write(proj_a.join("beta.jsonl"), agent_thread()).unwrap();
    let outcome = library.restore(&trashed, |_| {}).unwrap();
    assert_eq!(outcome[0].refusal, Some(Refusal::Taken));
    assert!(!proj_b.join("beta.jsonl").exists());

    // Two active copies across different homes are ambiguous and cannot leave.
    fs::create_dir_all(&proj_b).unwrap();
    fs::write(proj_b.join("beta.jsonl"), agent_thread()).unwrap();
    let outcome = library.discard(&beta, |_| {}).unwrap();
    assert_eq!(outcome[0].refusal, Some(Refusal::Ambiguous));

    // Permanent deletion asks each home's adapter for traces separately.
    fs::remove_file(proj_a.join("beta.jsonl")).unwrap();
    fs::remove_file(proj_b.join("beta.jsonl")).unwrap();
    static ASKED: AtomicU32 = AtomicU32::new(0);
    struct Counting;
    impl Eraser for Counting {
        fn erase(&mut self, _: &Path, _: &[&str]) -> hh_core::Result<()> {
            ASKED.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
    }
    let hooked = |home: &Path| {
        Arc::new(Hooked {
            claude: Claude::new(home.to_owned()),
            link: |_| {},
            traces: || Traces::Erasable(Box::new(Counting)),
            live: Box::new(|| false),
        }) as Arc<dyn Adapter>
    };
    let library = Library::open(
        vec![hooked(&home_a), hooked(&home_b)],
        &folder.path().join("data"),
        &folder.path().join("cache"),
    );
    library.refresh().unwrap();
    let alpha = ["active:claude:alpha".to_owned()];
    assert_eq!(library.discard(&alpha, |_| {}).unwrap()[0].error, None);
    let outcomes = library
        .delete(
            &["trash:claude:alpha".into(), "trash:claude:beta".into()],
            |_| {},
        )
        .unwrap();
    assert!(outcomes.iter().all(|o| o.error.is_none()));
    assert_eq!(ASKED.load(Ordering::Relaxed), 2);
}

#[test]
fn a_subagent_that_starts_during_discard_keeps_the_session_in_place() {
    struct FlipLive {
        inner: Claude,
        calls: AtomicU32,
        child_id: String,
    }

    impl Adapter for FlipLive {
        fn info(&self) -> HarnessInfo {
            self.inner.info()
        }
        fn home(&self) -> &Path {
            self.inner.home()
        }
        fn at(&self, home: &Path) -> Arc<dyn Adapter> {
            self.inner.at(home)
        }
        fn watch_roots(&self) -> Vec<PathBuf> {
            self.inner.watch_roots()
        }
        fn discover(&self) -> hh_core::Result<Vec<Source>> {
            self.inner.discover()
        }
        fn live(&self) -> hh_core::Result<HashSet<String>> {
            // Idle on the first check, then ONLY the child thread id is live on
            // the second check (after Leaving::take moved the root's files).
            let n = self.calls.fetch_add(1, Ordering::Relaxed);
            if n == 0 {
                Ok(HashSet::new())
            } else {
                Ok(HashSet::from([self.child_id.clone()]))
            }
        }
        fn load(&self, source: &Source, options: LoadOptions) -> hh_core::Result<Transcript> {
            self.inner.load(source, options)
        }
        fn detail(&self, source: &Source, item: &Item) -> hh_core::Result<Vec<Block>> {
            self.inner.detail(source, item)
        }
        fn blob(&self, source: &Source, blob: &BlobRef) -> hh_core::Result<Blob> {
            self.inner.blob(source, blob)
        }
        fn footprint(&self, sources: &[&Source]) -> hh_core::Result<Vec<PathBuf>> {
            self.inner.footprint(sources)
        }
        fn resume_command(&self, session: &str) -> Option<String> {
            self.inner.resume_command(session)
        }
    }

    let folder = tempfile::tempdir().unwrap();
    let home = folder.path().join("claude");
    let main_file = home.join(format!("projects/F--demo/{SESSION}.jsonl"));
    let agent_file = home.join(format!(
        "projects/F--demo/{SESSION}/subagents/agent-child1.jsonl"
    ));
    fs::create_dir_all(agent_file.parent().unwrap()).unwrap();
    fs::write(&main_file, main_thread()).unwrap();
    fs::write(&agent_file, agent_thread()).unwrap();

    let adapter = Arc::new(FlipLive {
        inner: Claude::new(home.clone()),
        calls: AtomicU32::new(0),
        child_id: format!("{SESSION}/agent-child1"),
    });
    let library = Library::open(
        vec![adapter],
        &folder.path().join("data"),
        &folder.path().join("cache"),
    );
    library.refresh().unwrap();

    let key = format!("active:claude:{SESSION}");
    let outcome = library.discard(std::slice::from_ref(&key), |_| {}).unwrap();
    assert_eq!(outcome[0].refusal, Some(Refusal::InUse));
    assert!(main_file.exists());
    assert!(agent_file.exists());
}

#[test]
fn antigravity_lifecycle_round_trip_across_multiple_homes() {
    use hh_antigravity::Antigravity;
    use rusqlite::Connection;

    let folder = tempfile::tempdir().unwrap();
    let home_cli = folder.path().join("antigravity-cli");
    let home_acp = folder.path().join("antigravity-acp");

    let root = "11111111-1111-1111-1111-111111111111";
    let child = "22222222-2222-2222-2222-222222222222";
    let other = "33333333-3333-3333-3333-333333333333";

    let write = |base: &Path, rel: &str, bytes: &[u8]| {
        let p = base.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, bytes).unwrap();
    };
    let make_db = |base: &Path, id: &str| {
        let p = base.join(format!("conversations/{id}.db"));
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        let con = Connection::open(&p).unwrap();
        con.execute_batch(
            "CREATE TABLE trajectory_metadata_blob (idx INTEGER PRIMARY KEY, data BLOB);
             CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, status INTEGER, \
             step_format INTEGER DEFAULT 0, metadata BLOB, step_payload BLOB);",
        )
        .unwrap();
        let uri = b"file:///F:/demo/atlas";
        let mut ws = vec![0x0a, uri.len() as u8];
        ws.extend_from_slice(uri);
        let mut blob = vec![0x0a, ws.len() as u8];
        blob.extend_from_slice(&ws);
        con.execute("INSERT INTO trajectory_metadata_blob VALUES (0, ?)", [blob])
            .unwrap();
    };

    // Session + subagent + real SQLite DBs + annotation + uploaded PNG in
    // `home_acp`.
    let pixel = hh_core::blob::Blob::decode(
        "image/png",
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
    )
    .unwrap()
    .bytes;
    make_db(&home_acp, root);
    make_db(&home_acp, child);
    write(
        &home_acp,
        &format!("annotations/{root}.pbtxt"),
        b"title:\"Alpha session\"\n",
    );
    write(
        &home_acp,
        &format!("brain/{root}/.user_uploaded/shot.png"),
        &pixel,
    );
    write(
        &home_acp,
        &format!("brain/{root}/.system_generated/subagents/{child}.json"),
        serde_json::json!({"conversationId": child, "subagentDescriptor": {"role": "Worker"}})
            .to_string()
            .as_bytes(),
    );
    let root_log = format!(
        "{}\n{}\n",
        serde_json::json!({
            "step_index": 0,
            "type": "USER_INPUT",
            "created_at": "2026-05-01T10:00:00Z",
            "content": "Inspect antigravity pack needle",
            "media": [{"uri": format!("file:///x/brain/{root}/.user_uploaded/shot.png"), "mime_type": "image/png"}]
        }),
        serde_json::json!({
            "step_index": 1,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "created_at": "2026-05-01T10:00:05Z",
            "model": "gemini-4-neon-high",
            "input_tokens": 1_000,
            "cache_read_tokens": 10_000,
            "output_tokens": 200,
            "content": "Verified everything."
        }),
    );
    write(
        &home_acp,
        &format!("brain/{root}/.system_generated/logs/transcript_full.jsonl"),
        root_log.as_bytes(),
    );
    let child_log = format!(
        "{}\n",
        serde_json::json!({
            "step_index": 0,
            "type": "USER_INPUT",
            "created_at": "2026-05-01T10:00:02Z",
            "content": "Subagent check"
        })
    );
    write(
        &home_acp,
        &format!("brain/{child}/.system_generated/logs/transcript_full.jsonl"),
        child_log.as_bytes(),
    );

    // Real `conversation_summaries.db` with an active subagent whose
    // `parent_conversation_id` is empty: `Library::discard(root)` must refuse!
    let sum_path = home_acp.join("conversation_summaries.db");
    let sum_con = Connection::open(&sum_path).unwrap();
    sum_con
        .execute_batch(
            "CREATE TABLE conversation_summaries (
                 conversation_id TEXT PRIMARY KEY,
                 title TEXT,
                 status TEXT,
                 not_fully_idle INTEGER,
                 parent_conversation_id TEXT,
                 agent_name TEXT
             );",
        )
        .unwrap();
    sum_con
        .execute(
            "INSERT INTO conversation_summaries VALUES (?1, 'Root', 'CASCADE_RUN_STATUS_IDLE', 0, \
             '', '')",
            [root],
        )
        .unwrap();
    sum_con
        .execute(
            "INSERT INTO conversation_summaries VALUES (?1, 'Child', \
             'CASCADE_RUN_STATUS_RUNNING', 1, '', 'Worker')",
            [child],
        )
        .unwrap();
    drop(sum_con);
    write(
        &home_acp,
        "daemon/alive.json",
        serde_json::json!({"pid": std::process::id()})
            .to_string()
            .as_bytes(),
    );

    // Second session in `home_cli`.
    make_db(&home_cli, other);
    write(
        &home_cli,
        &format!("brain/{other}/.system_generated/logs/transcript_full.jsonl"),
        format!(
            "{}\n",
            serde_json::json!({
                "step_index": 0,
                "type": "USER_INPUT",
                "created_at": "2026-05-01T11:00:00Z",
                "content": "CLI session"
            })
        )
        .as_bytes(),
    );

    let library = Library::open(
        vec![
            Arc::new(Antigravity::new(home_cli.clone())),
            Arc::new(Antigravity::new(home_acp.clone())),
        ],
        &folder.path().join("data"),
        &folder.path().join("cache"),
    );
    library.refresh().unwrap();

    // Enable cost estimates with LiteLLM's `gemini/` prefix and verify an exact
    // non-partial cost is computed for Antigravity sessions.
    library.set_estimates(true).unwrap();
    let table = serde_json::json!({
        "gemini/gemini-4-neon": {
            "input_cost_per_token": 3e-6,
            "cache_read_input_token_cost": 1.5e-7,
            "output_cost_per_token": 1.5e-5
        }
    });
    library
        .update_prices(Some(Download {
            etag: Some("v2".into()),
            bytes: serde_json::to_vec(&table).unwrap(),
        }))
        .unwrap();
    let snap = library.snapshot();
    assert_eq!(snap.harnesses.len(), 1);
    assert_eq!(snap.harnesses[0].id, "antigravity");
    assert_eq!(snap.sessions.len(), 2);
    let root_session = snap.sessions.iter().find(|s| s.id == root).unwrap();
    let cost = root_session
        .cost
        .expect("expected Antigravity cost estimate");
    assert!(!cost.is_partial);
    // 1000 * 3e-6 + 10000 * 1.5e-7 + 200 * 1.5e-5 = 0.003 + 0.0015 + 0.003 = 0.0075
    assert!((cost.usd - 0.0075).abs() < 1e-12);

    // While subagent is running (linked only via `subagents/*.json`), root cannot
    // be trashed.
    let active_key = format!("active:antigravity:{root}");
    let trash_key = format!("trash:antigravity:{root}");
    let refused = library
        .discard(std::slice::from_ref(&active_key), |_| {})
        .unwrap();
    assert_eq!(refused[0].refusal, Some(Refusal::InUse));
    assert!(home_acp.join(format!("conversations/{child}.db")).exists());

    // Stop the daemon so the session becomes idle, then discard cleanly.
    fs::remove_file(home_acp.join("daemon/alive.json")).unwrap();
    let root_db_before = fs::read(home_acp.join(format!("conversations/{root}.db"))).unwrap();
    assert_eq!(
        library
            .discard(std::slice::from_ref(&active_key), |_| {})
            .unwrap()[0]
            .error,
        None
    );
    assert!(!home_acp.join(format!("conversations/{root}.db")).exists());
    assert!(!home_acp.join(format!("conversations/{child}.db")).exists());
    assert!(!home_acp.join(format!("brain/{root}")).exists());
    assert!(!home_acp.join(format!("annotations/{root}.pbtxt")).exists());
    assert!(home_acp.join("conversation_summaries.db").exists());

    // Read thread, image, and search while in trash.
    let hits = library
        .search("needle", None, std::slice::from_ref(&trash_key))
        .unwrap();
    assert!(hits.iter().any(|h| h.key == trash_key));
    let view = serde_json::to_value(library.thread(&trash_key, Some(root)).unwrap()).unwrap();
    assert_eq!(view["head"]["cwd"].as_str(), Some("F:\\demo\\atlas"));
    let img_src = view["items"][0]["images"][0]["src"].as_str().unwrap();
    assert_eq!(library.image(img_src).unwrap().bytes, pixel);

    // Restore back into `home_acp` (never `home_cli`), byte-exact SQLite DB.
    assert_eq!(
        library
            .restore(std::slice::from_ref(&trash_key), |_| {})
            .unwrap()[0]
            .error,
        None
    );
    assert_eq!(
        fs::read(home_acp.join(format!("conversations/{root}.db"))).unwrap(),
        root_db_before
    );
    assert!(home_acp.join(format!("conversations/{child}.db")).exists());
    assert!(!home_cli.join(format!("conversations/{root}.db")).exists());

    // Back up, import into a fresh library with both cli and acp homes; pack
    // from `antigravity-acp` routes to `antigravity-acp` by folder name.
    let backup_dir = folder.path().join("backups");
    let backup = library
        .back_up(std::slice::from_ref(&active_key), &backup_dir, |_| {})
        .unwrap();
    assert_eq!(backup[0].error, None);
    let pack_file = fs::read_dir(&backup_dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();

    let imported_cli = folder.path().join("other/antigravity-cli");
    let imported_acp = folder.path().join("other/antigravity-acp");
    fs::create_dir_all(&imported_cli).unwrap();
    fs::create_dir_all(&imported_acp).unwrap();
    let fresh = Library::open(
        vec![
            Arc::new(Antigravity::new(imported_cli.clone())),
            Arc::new(Antigravity::new(imported_acp.clone())),
        ],
        &folder.path().join("data2"),
        &folder.path().join("cache2"),
    );
    fresh.refresh().unwrap();
    let imported = fresh.import(&[pack_file]).unwrap();
    assert_eq!(imported[0].error, None);
    assert!(
        imported_acp
            .join(format!("conversations/{root}.db"))
            .exists()
    );
    assert!(
        imported_acp
            .join(format!("conversations/{child}.db"))
            .exists()
    );
    assert!(
        !imported_cli
            .join(format!("conversations/{root}.db"))
            .exists()
    );

    // Permanent delete from original home reports leftover because
    // `conversation_summaries.db` exists.
    assert_eq!(
        library.discard(&[active_key], |_| {}).unwrap()[0].error,
        None
    );
    let deleted = library.delete(&[trash_key], |_| {}).unwrap();
    assert_eq!(deleted[0].error, None);
    assert!(deleted[0].leftover);
}
