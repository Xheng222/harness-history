use std::collections::BTreeSet;
use std::collections::HashSet;
use std::fs::File;
use std::fs::{self};
use std::path::Path;
use std::path::PathBuf;

use hh_codex::Codex;
use hh_core::*;
use rusqlite::Connection;
use serde_json::Value;
use serde_json::json;
use tempfile::TempDir;
use walkdir::WalkDir;

fn fixture() -> Codex {
    Codex::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/home"))
}

#[test]
fn a_missing_rollout_folder_is_empty_but_a_broken_one_fails_discovery() {
    for folder in ["sessions", "archived_sessions"] {
        let home = TempDir::new().unwrap();
        let adapter = Codex::new(home.path().to_owned());
        assert!(adapter.discover().unwrap().is_empty());
        fs::write(home.path().join(folder), []).unwrap();
        assert!(adapter.discover().is_err());
    }
}

#[test]
fn only_the_root_of_a_rollout_tree_can_be_a_link() {
    #[cfg(unix)]
    use std::os::unix::fs::symlink;
    #[cfg(windows)]
    use std::os::windows::fs::symlink_dir as symlink;

    let home = TempDir::new().unwrap();
    let adapter = Codex::new(home.path().to_owned());
    for name in ["sessions", "archived_sessions"] {
        let target = home.path().join(format!("real-{name}"));
        fs::create_dir(&target).unwrap();
        fs::write(target.join(format!("rollout-{name}.jsonl")), "{}").unwrap();
        let link = symlink(&target, home.path().join(name));
        #[cfg(windows)]
        if link.as_ref().is_err_and(|e| e.raw_os_error() == Some(1314)) {
            return; // Creating a symlink requires Developer Mode or the symlink privilege.
        }
        link.unwrap();
        let nested = home.path().join(format!("nested-{name}"));
        fs::create_dir(&nested).unwrap();
        fs::write(nested.join("rollout-hidden.jsonl"), "{}").unwrap();
        symlink(nested, target.join("nested")).unwrap();
    }
    let found = tree(&adapter);
    assert_eq!(found.len(), 2);
    assert!(found.iter().all(|thread| thread.id != "hidden"));
}

fn tree(adapter: &Codex) -> Vec<Source> {
    let mut sources = adapter.discover().unwrap();
    sources.sort_by(|a, b| a.id.cmp(&b.id));
    sources
}

fn read(adapter: &Codex, source: &Source) -> Transcript {
    let t = adapter.load(source, LoadOptions::default()).unwrap();
    assert_eq!(t.spending.total(), t.head.usage);
    t
}

fn call<'a>(t: &'a Transcript, id: &str) -> (&'a Item, &'a ToolCall) {
    t.items
        .iter()
        .find_map(|item| match &item.body {
            Body::Tool(tool) if tool.call_id == id => Some((item, tool)),
            _ => None,
        })
        .unwrap()
}

fn prompts(t: &Transcript) -> Vec<&str> {
    t.items
        .iter()
        .filter_map(|item| match &item.body {
            Body::Prompt(p) => Some(p.text.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn discovers_archives_nested_agents_and_titles() {
    let a = fixture();
    let rows = tree(&a);
    let [main, child, nested, old] = rows.as_slice() else {
        panic!("expected four threads")
    };
    assert_eq!(main.title.as_deref(), Some("地图导出边界检查"));
    assert!(old.archived && !main.archived && !main.live);
    assert_eq!(child.parent.as_ref(), Some(&main.id));
    assert_eq!(nested.session, main.id);
    assert_eq!(nested.parent.as_ref(), Some(&child.id));
    assert_eq!(
        nested.agent.as_ref().unwrap().task.as_deref(),
        Some("limits")
    );
    let files = a.footprint(&[main, child, nested]).unwrap();
    assert_eq!(files.len(), 3);
    assert!(
        files
            .iter()
            .all(|path| path.starts_with("sessions") && a.home().join(path).is_file())
    );
    let t = read(&a, main);
    for id in ["review-call", "again", "wait"] {
        assert_eq!(call(&t, id).1.child.as_ref(), Some(&child.id))
    }
    assert_eq!(call(&t, "review-call").1.kind, ToolKind::Agent);
    for id in ["again", "wait"] {
        let tool = call(&t, id).1;
        assert_eq!(tool.kind, ToolKind::Other);
        assert_eq!(tool.title, "review");
    }
    let review = read(&a, child);
    assert_eq!(review.head.forked_from, None);
    assert_eq!(call(&review, "limits").1.child.as_ref(), Some(&nested.id));
    assert_eq!(
        prompts(&review),
        [
            "Check the crop bounds and review the fix.",
            "Please confirm the single-pixel case."
        ]
    );
    assert!(matches!(&review.items[0].body,Body::Prompt(p) if p.author==Author::Agent));
    assert_eq!(
        prompts(&read(&a, nested)),
        ["Verify the half-open interval on a one-pixel input."]
    );
    let blocks = a.detail(child, call(&review, "sample").0).unwrap();
    assert!(
        blocks
            .iter()
            .any(|b| matches!(b,Block::Image(img) if img.size==Some((1,1))))
    );
    let archived = read(&a, old);
    assert_eq!(
        prompts(&archived)[0],
        "How should we validate a cached response?"
    );
    assert_eq!(call(&archived, "search").1.kind, ToolKind::Web);
    assert_eq!(call(&archived, "docs").1.kind, ToolKind::Mcp);
}

#[test]
fn projects_messages_commands_edits_and_notices_once() {
    let a = fixture();
    let main = &tree(&a)[0];
    let t = read(&a, main);
    let summary = Summary::of(&t);
    assert_eq!((summary.prompts, summary.tools), (2, 10));
    assert_eq!(t.head.cwd.as_deref(), Some(r"F:\work\atlas"));
    assert_eq!(t.head.models, ["gpt-5.4", "gpt-5.4-mini"]);
    assert_eq!(
        t.head.usage,
        Usage {
            input: 850,
            cache_read: 700,
            cache_write: 50,
            output: 300,
            reasoning: 80
        }
    );
    assert_eq!(t.items.iter().filter(|i| i.superseded).count(), 3);
    assert_eq!(
        t.items
            .iter()
            .filter(|i| matches!(i.body, Body::Thinking { .. }))
            .count(),
        1
    );
    assert_eq!(
        t.items
            .iter()
            .filter(|i| matches!(i.body, Body::Reply { .. }))
            .count(),
        4
    );
    let Body::Prompt(prompt) = &t.items[0].body else {
        panic!()
    };
    assert_eq!(prompt.images.len(), 1);
    assert_eq!(prompt.images[0].size, Some((1, 1)));
    assert!(
        a.blob(main, &prompt.images[0])
            .unwrap()
            .bytes
            .starts_with(b"\x89PNG")
    );
    let (item, failed) = call(&t, "fail");
    assert_eq!((failed.status, failed.ms), (ToolStatus::Error, Some(420)));
    assert!(failed.text.is_none());
    assert!(failed.subtitle.is_none());
    let blocks = a.detail(main, item).unwrap();
    assert!(
        matches!(&blocks[0], Block::Code { role: Role::Input, text, .. }
        if text == "cargo test export::last_column")
    );
    assert!(
        blocks.iter().any(
            |b| matches!(b,Block::Output{role:Role::Error,text} if text.contains("width == 1"))
        )
    );
    assert_eq!(call(&t, "plan").1.kind, ToolKind::Plan);
    assert_eq!(call(&t, "where").1.kind, ToolKind::Question);
    let inspect = call(&t, "inspect").1;
    assert_eq!(inspect.kind, ToolKind::Read);
    assert_eq!(inspect.title, "src/export.rs");
    assert_eq!(inspect.subtitle, None);
    assert_eq!(inspect.ms, Some(23));
    let (item, fix) = call(&t, "fix");
    assert_eq!(
        fix.delta,
        Some(Delta {
            added: 1,
            removed: 1
        })
    );
    assert!(matches!(&a.detail(main,item).unwrap()[0],Block::Diff(f) if f.path=="src/export.rs"));
    let compact = t
        .items
        .iter()
        .find(|i| matches!(&i.body,Body::Notice(n) if n.kind==NoticeKind::Compaction))
        .unwrap();
    assert!(
        matches!(&a.detail(main,compact).unwrap()[0],Block::Markdown{text,..} if text.contains("exclusive right edge"))
    );
    let index = a.load(main, LoadOptions { tool_text: true }).unwrap();
    assert!(
        call(&index, "fail")
            .1
            .text
            .as_ref()
            .unwrap()
            .contains("width == 1")
    );
    assert_eq!(t.items.len(), index.items.len());
}

fn home() -> (TempDir, Codex) {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("sessions")).unwrap();
    let adapter = Codex::new(dir.path().to_owned());
    (dir, adapter)
}

fn write(a: &Codex, id: &str, rows: &[Value]) -> PathBuf {
    let path = a
        .home()
        .join("sessions")
        .join(format!("rollout-{id}.jsonl"));
    let rows: String = rows.iter().map(|v| format!("{v}\n")).collect();
    fs::write(&path, rows).unwrap();
    path
}

fn meta(id: &str) -> Value {
    json!({"type":"session_meta","payload":{"id":id,"source":"cli"}})
}
fn response(v: Value) -> Value {
    json!({"type":"response_item","payload":v})
}
fn event(v: Value) -> Value {
    json!({"type":"event_msg","payload":v})
}
fn user(text: &str) -> Value {
    response(json!({"type":"message","role":"user","content":[{"type":"input_text","text":text}]}))
}

#[test]
fn completion_errors_are_shown_once_per_turn_and_still_end_the_turn() {
    let (_dir, a) = home();
    let message = "Upload failed.\nConnection closed.";
    write(
        &a,
        "errors",
        &[
            meta("errors"),
            event(json!({"type":"task_started"})),
            user("Upload the report"),
            event(json!({"type":"error","message":message})),
            event(json!({"type":"task_complete","error":{"message":message}})),
            event(json!({"type":"turn_started"})),
            user("Try again"),
            event(json!({"type":"turn_complete","error":{"message":message}})),
            user("Try a different server"),
            event(json!({"type":"task_complete","error":"Server unavailable"})),
            event(json!({"type":"thread_rolled_back","num_turns":1})),
        ],
    );
    let row = &tree(&a)[0];
    let t = read(&a, row);
    assert_eq!(t.items.len(), 6);
    for item in [&t.items[1], &t.items[3]] {
        assert!(!item.superseded);
        let Body::Notice(n) = &item.body else {
            panic!()
        };
        assert_eq!(n.kind, NoticeKind::Error);
        assert_eq!(n.text, "Upload failed. Connection closed.");
        assert!(n.expandable);
        assert!(
            matches!(&a.detail(row, item).unwrap()[0], Block::Markdown { text, .. } if text == message)
        );
    }
    assert!(t.items[5].superseded);
    assert!(matches!(&t.items[5].body, Body::Notice(n) if n.text == "Server unavailable"));
}

#[test]
fn strips_only_paired_context_tags_and_keeps_the_request() {
    let (_dir, a) = home();
    let context = r#"<codex_internal_context source="ide">open files</codex_internal_context>"#;
    let similar = "<environment_contextual>example</environment_contextual>";
    let unclosed = "<environment_context>show the syntax";
    write(
        &a,
        "context",
        &[
            meta("context"),
            user(context),
            user(&format!(
                "{context}\n<skill name=\"lint\">rules</skill>\nCheck this file"
            )),
            user(similar),
            user(unclosed),
            response(json!({"type":"message","role":"user","content":[
                {"type":"input_text","text":"<image name=\"icon.png\">"},
                {"type":"input_image","image_url":"data:image/png;base64,AA=="},
                {"type":"input_text","text":"</image>"}
            ]})),
        ],
    );
    let t = read(&a, &tree(&a)[0]);
    assert_eq!(prompts(&t), ["Check this file", similar, unclosed, ""]);
    assert!(matches!(&t.items[3].body, Body::Prompt(p) if p.images.len() == 1));
}

#[test]
fn web_searches_pair_by_action_once_and_preserve_repeated_calls() {
    let (_dir, a) = home();
    let action = json!({"type":"search","query":"atlas","queries":["atlas","charts"]});
    let projected = |id: &str| {
        event(json!({"type":"item_completed","item":{"type":"WebSearch","id":id,"action":action}}))
    };
    let raw = || response(json!({"type":"web_search_call","action":action}));
    write(
        &a,
        "search",
        &[
            meta("search"),
            projected("a"),
            raw(),
            projected("b"),
            raw(),
            raw(),
            projected("c"),
            projected("d"),
            projected("e"),
            response(json!({"type":"web_search_call","action":{
                "type":"search","query":"atlas","queries":["atlas","maps"]
            }})),
            raw(),
            raw(),
        ],
    );
    let t = read(&a, &tree(&a)[0]);
    let ids: Vec<_> = t
        .items
        .iter()
        .map(|item| {
            let Body::Tool(tool) = &item.body else {
                panic!()
            };
            assert_eq!(tool.kind, ToolKind::Web);
            tool.call_id.as_str()
        })
        .collect();
    assert_eq!(ids, ["a", "b", "c", "d", "e", "", "", ""]);
}

#[test]
fn only_successful_edits_have_a_delta() {
    let (_dir, a) = home();
    let patch = "*** Begin Patch\n*** Add File: report.md\n+Report\n*** End Patch";
    let edit = |id: &str| {
        response(json!({"type":"custom_tool_call","name":"apply_patch","call_id":id,"input":patch}))
    };
    let completed = |id: &str, status: &str| {
        event(json!({"type":"item_completed","item":{
            "type":"FileChange","id":id,"status":status,
            "changes":{"report.md":{"type":"add","content":"Report\n"}}
        }}))
    };
    write(
        &a,
        "edits",
        &[
            meta("edits"),
            edit("pending"),
            edit("failed"),
            response(
                json!({"type":"custom_tool_call_output","call_id":"failed","is_error":true,"output":"Conflict"}),
            ),
            completed("denied", "declined"),
            edit("merged"),
            completed("merged", "failed"),
            response(
                json!({"type":"custom_tool_call","name":"exec","call_id":"wrapped",
                "input":format!("await tools.apply_patch(`{patch}`)")}),
            ),
            response(json!({"type":"custom_tool_call_output","call_id":"wrapped",
                "output":[{"type":"input_text","text":"rejected by user"}]})),
            completed("saved", "completed"),
        ],
    );
    let t = read(&a, &tree(&a)[0]);
    for (id, status) in [
        ("pending", ToolStatus::Pending),
        ("failed", ToolStatus::Error),
        ("denied", ToolStatus::Denied),
        ("merged", ToolStatus::Error),
        ("wrapped", ToolStatus::Denied),
    ] {
        let tool = call(&t, id).1;
        assert_eq!(tool.title, "report.md");
        assert_eq!(tool.status, status);
        assert_eq!(tool.delta, None);
    }
    assert_eq!(call(&t, "saved").1.delta.unwrap().added, 1);
}

fn session_files(a: &dyn Adapter, session: &str, rows: &[Source]) -> BTreeSet<PathBuf> {
    let sources: Vec<_> = rows.iter().filter(|s| s.session == session).collect();
    let mut files = BTreeSet::new();
    for path in a.footprint(&sources).unwrap() {
        for entry in WalkDir::new(a.home().join(path)).follow_root_links(false) {
            let entry = entry.unwrap();
            if entry.file_type().is_file() {
                files.insert(entry.path().strip_prefix(a.home()).unwrap().to_owned());
            }
        }
    }
    files
}

fn check_footprints(a: &Codex) {
    let rows = tree(a);
    assert!(!rows.is_empty());
    for main in rows.iter().filter(|s| s.parent.is_none()) {
        let expected = session_files(a, &main.id, &rows);
        let empty = tempfile::tempdir().unwrap();
        for path in &expected {
            let to = empty.path().join(path);
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::copy(a.home().join(path), to).unwrap();
        }
        let unpacked = a.at(empty.path());
        let found = unpacked.discover().unwrap();
        assert!(found.iter().all(|s| s.session == main.id));
        assert_eq!(
            found.len(),
            rows.iter().filter(|s| s.session == main.id).count()
        );
        assert_eq!(session_files(&*unpacked, &main.id, &found), expected);
    }
}

#[test]
fn each_fixture_session_owns_the_same_files_in_an_empty_home() {
    check_footprints(&fixture());
}

#[test]
fn writer_locks_protect_the_entire_session_even_after_files_move() {
    let (_dir, a) = home();
    let child = |id: &str, parent: &str| {
        let mut row = meta(id);
        row["payload"]["parent_thread_id"] = json!(parent);
        write(&a, id, &[row]);
    };
    write(&a, "main", &[meta("main")]);
    write(&a, "other", &[meta("other")]);
    child("first", "main");
    child("nested", "first");
    let locks = a.home().join("thread-writer-locks");
    fs::create_dir(&locks).unwrap();
    let acquire = |name: &str| {
        let file = File::create(locks.join(format!("{name}.lock"))).unwrap();
        file.lock().unwrap();
        file
    };
    let _coordination = acquire(".coordination");
    drop(acquire("other"));
    let nested = acquire("nested");
    let expected = HashSet::from(["main".to_owned()]);
    assert_eq!(a.live().unwrap(), expected);
    for row in tree(&a) {
        assert_eq!(row.live, row.session == "main");
    }
    drop(nested);
    assert!(a.live().unwrap().is_empty());
    let new = acquire("new");
    fs::write(
        a.home().join("sessions/rollout-new.jsonl"),
        br#"{"type":"session_meta","pay"#,
    )
    .unwrap();
    tree(&a);
    assert_eq!(a.live().unwrap(), HashSet::from(["new".to_owned()]));
    child("new", "first");
    assert_eq!(a.live().unwrap(), expected);
    drop(new);
    fs::rename(a.home().join("sessions"), a.home().join("taken")).unwrap();
    let _first = acquire("first");
    assert_eq!(a.live().unwrap(), expected);
}

#[test]
fn read_only_side_files_survive_removal_restore_and_writer_locks() {
    let (_dir, a) = home();
    let path = write(
        &a,
        "alpha",
        &[meta("alpha"), user("Inspect the import queue.")],
    );
    let state = a.home().join("state_5.sqlite");
    let db = Connection::open(&state).unwrap();
    db.execute_batch(
        "CREATE TABLE threads(id TEXT PRIMARY KEY, name TEXT, title TEXT, rollout_path TEXT);
        INSERT INTO threads VALUES('alpha','Queue inspection','Default \
         title','rollout-alpha.jsonl');",
    )
    .unwrap();
    drop(db);
    let before = fs::read(&state).unwrap();
    fs::create_dir(a.home().join("thread-writer-locks")).unwrap();
    let lock = File::create(a.home().join("thread-writer-locks/alpha.lock")).unwrap();
    lock.lock().unwrap();
    let main = &tree(&a)[0];
    disk::open_alone(&state).unwrap();
    assert!(main.live);
    assert_eq!(main.title.as_deref(), Some("Queue inspection"));
    drop(lock);
    assert!(!tree(&a)[0].live);
    fs::create_dir_all(a.home().join("generated_images/alpha")).unwrap();
    fs::write(
        a.home().join("generated_images/alpha/preview.png"),
        b"image",
    )
    .unwrap();
    assert_eq!(a.footprint(&[main]).unwrap().len(), 2);
    check_footprints(&a);
    let elsewhere = a.home().join("removed");
    fs::rename(&path, &elsewhere).unwrap();
    assert!(tree(&a).is_empty());
    fs::rename(&elsewhere, &path).unwrap();
    assert_eq!(tree(&a)[0].title, main.title);
    assert_eq!(fs::read(state).unwrap(), before);
}

#[test]
fn orphan_truncated_line_and_compressed_spans() {
    let (_dir, a) = home();
    let mut h = meta("orphan");
    h["payload"]["source"] = json!({"subagent":{"thread_spawn":{"parent_thread_id":"absent"}}});
    h["payload"]["forked_from_id"] = json!("absent");
    let file = write(
        &a,
        "orphan",
        &[
            h,
            json!({"type":"future"}),
            user("Which tests failed?"),
            event(json!({"type":"user_message","message":"Which tests failed?"})),
            response(
                json!({"type":"local_shell_call","id":"ls","action":{"command":["bash","-lc","cargo test"]}}),
            ),
            response(
                json!({"type":"function_call_output","call_id":"ls","output":"Exit code: 2\nOutput:\nmissing input"}),
            ),
            event(json!({"type":"error","message":"Response interrupted"})),
        ],
    );
    let mut data = fs::read(&file).unwrap();
    data.extend_from_slice(br#"{"type":"response_item","pay"#);
    fs::write(
        file.with_extension("jsonl.zst"),
        zstd::encode_all(&data[..], 1).unwrap(),
    )
    .unwrap();
    fs::remove_file(file).unwrap();
    check_footprints(&a);
    let row = &tree(&a)[0];
    assert!(row.parent.is_none() && row.agent.is_none() && row.session == row.id);
    let t = read(&a, row);
    assert_eq!(t.head.forked_from, None);
    assert_eq!(prompts(&t), ["Which tests failed?"]);
    assert_eq!(call(&t, "ls").1.title, "cargo test");
    assert!(matches!(
        t.items.last().unwrap().body,
        Body::Notice(Notice {
            kind: NoticeKind::Error,
            ..
        })
    ));
    assert!(
        matches!(&a.detail(row,call(&t,"ls").0).unwrap()[1],Block::Output{text,..} if text.contains("missing input"))
    );
}

#[test]
fn compressed_rollout_can_be_archived_after_each_read() {
    let (_dir, a) = home();
    let sample = File::open(&tree(&fixture())[1].path).unwrap();
    let path = a.home().join("sessions/rollout-sample.jsonl.zst");
    fs::write(&path, zstd::encode_all(sample, 1).unwrap()).unwrap();

    let row = &tree(&a)[0];
    let t = read(&a, row);
    disk::open_alone(&path).unwrap();

    let blocks = a.detail(row, call(&t, "sample").0).unwrap();
    disk::open_alone(&path).unwrap();

    let image = blocks
        .iter()
        .find_map(|b| match b {
            Block::Image(image) => Some(image),
            _ => None,
        })
        .unwrap();
    assert!(!a.blob(row, image).unwrap().bytes.is_empty());
    disk::open_alone(&path).unwrap();
}

fn tokens(total: u64, last: u64) -> Value {
    json!({"type":"token_usage_record","payload":{
        "thread_token_usage":{"input_tokens":total},
        "usage":{"input_tokens":last}
    }})
}

fn count(total: u64) -> Value {
    event(json!({"type":"token_count","info":{"total_token_usage":{"input_tokens":total}}}))
}

fn settings(values: Value) -> Value {
    event(json!({"type":"thread_settings_applied","thread_settings":values}))
}

fn shares(t: &Transcript) -> Vec<(&str, bool, u64, u64)> {
    t.spending
        .shares()
        .iter()
        .map(|share| {
            let r = &share.sum;
            assert_eq!(r.hour_write, 0);
            (r.model.as_str(), r.fast, share.above, r.usage.total())
        })
        .collect()
}

#[test]
fn spending_uses_the_model_tier_and_prompt_length_of_each_request() {
    let (_dir, a) = home();
    let mut other = tokens(320_000, 160_000);
    other["payload"]["model"] = json!("large");
    let mut long = tokens(752_001, 272_001);
    long["payload"]["usage"]["cached_input_tokens"] = json!(240_000);
    long["payload"]["thread_token_usage"]["cached_input_tokens"] = json!(240_000);
    write(
        &a,
        "models",
        &[
            meta("models"),
            json!({"type":"turn_context","payload":{"model":"small"}}),
            count(900_000),
            tokens(160_000, 160_000),
            settings(json!({"service_tier":"priority"})),
            other,
            settings(json!({"service_tier":"default"})),
            tokens(480_000, 160_000),
            long,
        ],
    );
    let t = read(&a, &tree(&a)[0]);
    assert_eq!(t.head.usage.total(), 752_001);
    assert_eq!(t.head.usage.cache_read, 240_000);
    assert_eq!(
        shares(&t),
        [
            ("small", false, 128_000, 320_000),
            ("large", true, 128_000, 160_000),
            ("small", false, 272_000, 272_001),
        ]
    );
}

#[test]
fn each_settings_snapshot_replaces_the_previous_tier() {
    let (_dir, a) = home();
    let mut unknown = tokens(150, 50);
    unknown["payload"]["model"] = json!("other");
    write(
        &a,
        "tiers",
        &[
            meta("tiers"),
            json!({"type":"turn_context","payload":{"model":"small"}}),
            settings(json!({"service_tier":"fast"})),
            tokens(10, 10),
            settings(json!({"model":"small"})),
            tokens(30, 20),
            settings(json!({"service_tier":"priority"})),
            tokens(60, 30),
            settings(json!({"model":"small","service_tier":null})),
            tokens(100, 40),
            settings(json!({"service_tier":"future"})),
            unknown,
            settings(json!({"service_tier":"default"})),
            tokens(210, 60),
        ],
    );
    let t = read(&a, &tree(&a)[0]);
    assert_eq!(
        shares(&t),
        [
            ("small", true, 0, 40),
            ("small", false, 0, 120),
            ("", false, 0, 50),
        ]
    );
}

#[test]
fn older_counters_charge_only_the_growth_under_the_current_model() {
    let (_dir, a) = home();
    write(
        &a,
        "old",
        &[
            meta("old"),
            count(15),
            json!({"type":"turn_context","payload":{"model":"first"}}),
            count(150_015),
            count(300_015),
            event(json!({"type":"model_changed","to_model":"second"})),
            count(300_015),
            count(300_065),
        ],
    );
    let t = read(&a, &tree(&a)[0]);
    assert_eq!(t.head.usage.input, 300_065);
    assert_eq!(
        shares(&t),
        [
            ("", false, 0, 15),
            ("first", false, 128_000, 300_000),
            ("second", false, 0, 50)
        ]
    );
}

#[test]
fn a_gap_in_the_totals_stays_separate_from_known_requests() {
    let (_dir, a) = home();
    write(
        &a,
        "gap",
        &[
            meta("gap"),
            json!({"type":"turn_context","payload":{"model":"first"}}),
            count(160_000),
            event(json!({"type":"model_changed","to_model":"second"})),
            tokens(320_000, 160_000),
            tokens(640_000, 160_000),
        ],
    );
    let t = read(&a, &tree(&a)[0]);
    assert_eq!(t.head.usage.input, 640_000);
    assert_eq!(
        shares(&t),
        [
            ("first", false, 128_000, 160_000),
            ("second", false, 128_000, 320_000),
            ("", false, 128_000, 160_000),
        ]
    );
}

#[test]
fn last_token_usage_separates_an_older_request_from_a_gap() {
    let (_dir, a) = home();
    let mut after_gap = count(480_000);
    after_gap["payload"]["info"]["last_token_usage"] = json!({"input_tokens":160_000});
    write(
        &a,
        "old",
        &[
            meta("old"),
            json!({"type":"turn_context","payload":{"model":"small"}}),
            count(160_000),
            after_gap,
        ],
    );
    let t = read(&a, &tree(&a)[0]);
    assert_eq!(
        shares(&t),
        [
            ("small", false, 128_000, 320_000),
            ("", false, 128_000, 160_000),
        ]
    );
}

#[test]
fn a_counter_reset_keeps_the_usage_of_each_model() {
    let (_dir, a) = home();
    write(
        &a,
        "restart",
        &[
            meta("restart"),
            json!({"type":"turn_context","payload":{"model":"old"}}),
            count(100),
            json!({"type":"turn_context","payload":{"model":"new"}}),
            count(30),
            count(40),
        ],
    );
    let t = read(&a, &tree(&a)[0]);
    assert_eq!(t.head.usage.input, 140);
    assert_eq!(shares(&t), [("old", false, 0, 100), ("new", false, 0, 40)]);
}

#[test]
fn a_fork_subtracts_inherited_tokens_only_before_a_reset() {
    let (_dir, a) = home();
    let mut head = meta("fork");
    head["payload"]["forked_from_id"] = json!("base");
    write(
        &a,
        "fork",
        &[head, tokens(110, 10), tokens(0, 0), tokens(20, 20)],
    );
    let t = read(&a, &tree(&a)[0]);
    assert_eq!(t.head.usage.input, 30);
}

#[test]
fn replay_and_cumulative_usage_do_not_leak_into_a_fork() {
    let (_dir, a) = home();
    let mut head = meta("fork");
    head["payload"]["forked_from_id"] = json!("base");
    head["payload"]["forked_from_ordinal_exclusive"] = json!(3);
    let fork_usage = |n| {
        json!({"type":"token_usage_record","payload":{
            "thread_id":"fork","usage":{"input_tokens":10,"output_tokens":5},
            "thread_token_usage":{"input_tokens":n,"output_tokens":n/2}
        }})
    };
    let mut rows = vec![
        head,
        user("Inherited"),
        fork_usage(100),
        user("New question"),
        json!({"type":"turn_context","payload":{"model":"branch"}}),
        fork_usage(110),
        fork_usage(110),
        json!({"type":"compacted","payload":{"message":""}}),
        count(9000),
        fork_usage(120),
        json!({"type":"token_usage_record","payload":{
            "thread_id":"base","thread_token_usage":{"input_tokens":500}
        }}),
    ];
    for (i, row) in rows.iter_mut().enumerate() {
        row["ordinal"] = json!(i)
    }
    write(&a, "fork", &rows);
    let fork = &tree(&a)[0];
    assert_eq!(fork.base, None);
    let t = read(&a, fork);
    assert_eq!(t.head.forked_from.as_deref(), Some("base"));
    assert_eq!(prompts(&t), ["New question"]);
    assert_eq!((t.head.usage.input, t.head.usage.output), (20, 10));
    assert_eq!(shares(&t), [("branch", false, 0, 30)]);
}

#[test]
fn reverts_keep_old_spans_and_show_discarded_turns() {
    let (_dir, a) = home();
    let first = write(
        &a,
        "draft",
        &[
            meta("draft"),
            user("Run tests"),
            response(
                json!({"type":"function_call","call_id":"test","name":"shell","arguments":{"command":["bash","-lc","cargo test"]}}),
            ),
            tokens(100, 100),
            user("Old path"),
        ],
    );
    let end = fs::metadata(first).unwrap().len() - format!("{}\n", user("Old path")).len() as u64;
    let mut next = meta("draft");
    next["payload"]["forked_from_id"] = json!("draft");
    next["payload"]["history_base"] = json!({"thread_id":"draft","end_byte_offset":end});
    write(&a, "draft_next", &[next, user("New path"), tokens(110, 30)]);
    let rows = tree(&a);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].base, None);
    assert_eq!(a.footprint(&[&rows[0]]).unwrap().len(), 2);
    let t = read(&a, &rows[0]);
    assert_eq!(t.head.forked_from, None);
    assert_eq!(t.head.usage.input, 130);
    assert_eq!(prompts(&t), ["Run tests", "Old path", "New path"]);
    assert!(t.items[2].superseded && !t.items[3].superseded);
    assert!(
        matches!(&a.detail(&rows[0],call(&t,"test").0).unwrap()[0],Block::Code{text,..} if text=="cargo test")
    );
}

#[test]
fn fork_depends_on_the_thread_that_owns_the_referenced_rollout() {
    let (_dir, a) = home();
    let linked = |id: &str, rollout: &str, file: &Path| {
        let mut head = meta(id);
        head["payload"]["history_base"] = json!({
            "thread_id": rollout, "end_byte_offset": fs::metadata(file).unwrap().len()
        });
        head
    };
    let original = write(&a, "owner", &[meta("owner"), user("Try a smaller crop.")]);
    let revision = write(&a, "owner_revision", &[linked("owner", "owner", &original)]);
    let mut fork = linked("fork", "revision", &revision);
    fork["payload"]["forked_from_id"] = json!("owner");
    let branch = write(&a, "fork", &[fork, user("Use a larger preview.")]);
    write(&a, "fork_tail", &[linked("fork", "fork", &branch)]);
    let mut second = linked("second", "revision", &revision);
    second["payload"]["forked_from_id"] = json!("fork");
    write(&a, "second", &[second, user("Try another crop.")]);

    let rows = tree(&a);
    let [fork, owner, second] = rows.as_slice() else {
        panic!()
    };
    assert_eq!(read(&a, fork).head.forked_from.as_ref(), Some(&owner.id));
    assert_eq!(fork.base.as_ref(), Some(&owner.id));
    assert_eq!(read(&a, second).head.forked_from.as_ref(), Some(&fork.id));
    assert_eq!(second.base.as_ref(), Some(&owner.id));
    assert_eq!(owner.base, None);
    assert_eq!(fork.id, fork.session);
    assert_eq!(a.footprint(&[fork]).unwrap().len(), 2);
    check_footprints(&a);
    fs::remove_file(revision).unwrap();
    let fork = &tree(&a)[0];
    assert_eq!(read(&a, fork).head.forked_from.as_deref(), Some("owner"));
    assert_eq!(fork.base, None);
}

#[test]
fn command_details_show_only_changed_directories_and_failed_exit_codes() {
    let (_dir, a) = home();
    let mut head = meta("shell");
    head["payload"]["cwd"] = json!(r"F:\work\atlas");
    let same = if cfg!(windows) {
        "f:/WORK/Atlas"
    } else {
        r"F:\work\atlas"
    };
    let shell = |id: &str, cwd: &str| {
        response(json!({
            "type":"function_call","call_id":id,"name":"exec_command",
            "arguments":{"cmd":"cargo test","workdir":cwd}
        }))
    };
    let result = |id: &str, text: &str| {
        response(json!({
            "type":"function_call_output","call_id":id,"output":text
        }))
    };
    let completed = |id: &str, cwd: &str, exit: i64| {
        event(json!({
            "type":"item_completed","item":{
                "type":"CommandExecution","command":["pwsh","-Command","cargo test"],
                "cwd":cwd,"id":id,"exit_code":exit,"aggregated_output":"done"
            }
        }))
    };
    write(
        &a,
        "shell",
        &[
            head,
            shell("local", same),
            result("local", r#"{"output":"done","metadata":{"exit_code":0}}"#),
            shell("external", r"F:\work\other"),
            result("external", r#"{"output":"failed","exit_code":101}"#),
            completed("ok", same, 0),
            completed("failed", r"F:\work\other", 101),
            shell("plain", same),
            result(
                "plain",
                "Exit code: 0\nWall time: 1 second\nOutput:\nExit code: 0\n",
            ),
        ],
    );
    let row = &tree(&a)[0];
    let t = read(&a, row);
    let blocks = |id| a.detail(row, call(&t, id).0).unwrap();
    for id in ["local", "ok"] {
        assert!(matches!(blocks(id).as_slice(), [
            Block::Code { role: Role::Input, text: cmd, .. },
            Block::Output { role: Role::Output, text: out }
        ] if cmd == "cargo test" && out == "done"));
    }
    for id in ["external", "failed"] {
        assert!(matches!(blocks(id).as_slice(), [
            Block::Code { role: Role::Input, text: cmd, .. },
            Block::Output { role: Role::Error, text: exit },
            Block::Output { .. }
        ] if cmd == "# in F:\\work\\other\ncargo test" && exit == "Exit code: 101"));
    }
    assert!(matches!(&blocks("plain")[1], Block::Output { text, .. }
        if text == "Wall time: 1 second\nOutput:\nExit code: 0\n"));
}

#[test]
fn projected_commands_and_images_share_a_wrapper_without_duplicating_its_output() {
    let (_dir, a) = home();
    let first = "data:image/png;base64,AQ==";
    let second = "data:image/png;base64,Ag==";
    write(
        &a,
        "images",
        &[
            meta("images"),
            response(
                json!({"type":"custom_tool_call","name":"exec","call_id":"js","input":"await renderExamples()"}),
            ),
            event(
                json!({"type":"item_completed","item":{"type":"CommandExecution","id":"cmd","command":["pwsh","-Command","cargo run"],"exit_code":0,"aggregated_output":"2 files","duration":{"secs":1,"nanos":7000000}}}),
            ),
            event(
                json!({"type":"item_completed","item":{"type":"ImageView","id":"first","path":"a.png"}}),
            ),
            event(
                json!({"type":"item_completed","item":{"type":"ImageView","id":"second","path":"b.png"}}),
            ),
            response(
                json!({"type":"custom_tool_call_output","call_id":"js","output":[{"type":"input_text","text":"Script completed\nWall time 1.1 seconds\nOutput:\n"},{"type":"input_image","image_url":first},{"type":"input_image","image_url":second}]}),
            ),
        ],
    );
    let source = &tree(&a)[0];
    let t = read(&a, source);
    assert_eq!(t.items.len(), 3);
    assert_eq!(call(&t, "cmd").1.ms, Some(1007));
    let _refresh = tree(&a);
    for (name, byte) in [("first", 1), ("second", 2)] {
        let blocks = a.detail(source, call(&t, name).0).unwrap();
        let [Block::Code { .. }, Block::Image(image)] = blocks.as_slice() else {
            panic!("each call should have its own image")
        };
        assert_eq!(a.blob(source, image).unwrap().bytes, [byte]);
    }
}

#[test]
fn direct_calls_with_legacy_results_are_searchable_and_clipped() {
    let (_dir, a) = home();
    let long = "界".repeat(50000);
    write(
        &a,
        "tools",
        &[
            meta("tools"),
            response(
                json!({"type":"custom_tool_call","name":"exec","call_id":"wrapped","input":"text(await tools.shell_command({command:'cargo test'}))"}),
            ),
            response(
                json!({"type":"custom_tool_call_output","call_id":"wrapped","output":[{"type":"input_text","text":"Script completed\nWall time 1.2 seconds\nOutput:\n"},{"type":"input_text","text":"{\"output\":\"missing snapshot\",\"exit_code\":1,\"wall_time_seconds\":0.75}"}]}),
            ),
            response(
                json!({"type":"function_call","name":"write_stdin","call_id":"poll","arguments":{"chars":"","session_id":42}}),
            ),
            response(json!({"type":"function_call_output","call_id":"poll","output":long})),
            response(
                json!({"type":"function_call","name":"inspect_artifact","call_id":"generic","arguments":{"path":"debug.log"}}),
            ),
            response(
                json!({"type":"function_call_output","call_id":"generic","output":"rejected by user"}),
            ),
            event(
                json!({"type":"item_completed","item":{"type":"FileChange","id":"move","status":"completed","changes":{"src/a.rs":{"type":"update","unified_diff":"@@ -10,1 +10,2 @@\n-old\n+new\n+end","move_path":"src/b.rs"}}}}),
            ),
        ],
    );
    let row = &tree(&a)[0];
    let t = a.load(row, LoadOptions { tool_text: true }).unwrap();
    let wrapped = call(&t, "wrapped").1;
    assert_eq!(wrapped.title, "cargo test");
    assert_eq!(wrapped.kind, ToolKind::Shell);
    assert_eq!(wrapped.status, ToolStatus::Error);
    assert_eq!(wrapped.ms, Some(750));
    let (poll, tool) = call(&t, "poll");
    assert_eq!(tool.title, "Wait for process 42");
    assert!(tool.text.as_ref().unwrap().len() < text::SEARCH_LIMIT + tool.title.len() + 2);
    assert!(
        a.detail(row, poll)
            .unwrap()
            .iter()
            .any(|b| matches!(b,Block::Output{text,..} if text==&long))
    );
    let generic = call(&t, "generic").1;
    assert_eq!(generic.status, ToolStatus::Denied);
    assert_eq!(generic.title, "debug.log");
    let (item, move_call) = call(&t, "move");
    assert_eq!(
        move_call.delta,
        Some(Delta {
            added: 2,
            removed: 1
        })
    );
    let blocks = a.detail(row, item).unwrap();
    let Block::Diff(diff) = &blocks[0] else {
        panic!()
    };
    assert_eq!(
        diff.change,
        Change::Move {
            to: "src/b.rs".into()
        }
    );
    assert_eq!(diff.hunks[0].old_start, 10);
}

#[test]
fn reads_unwrapped_items_and_the_latest_complete_index_entry() {
    let (_dir, a) = home();
    write(
        &a,
        "legacy",
        &[
            json!({"id":"legacy","cwd":"F:\\work\\garden","timestamp":"2025-08-21T12:00:00Z"}),
            json!({"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>demo</environment_context>"},{"type":"input_text","text":"Check the weather station."}]}),
            json!({"type":"function_call","call_id":"read","name":"shell","arguments":"{\"command\":[\"sh\",\"-c\",\"cat sample.txt\"]}"}),
            json!({"type":"function_call_output","call_id":"read","output":"OK"}),
            json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"The last measurement is valid."}]}),
        ],
    );
    fs::write(
        a.home().join("session_index.jsonl"),
        concat!(
            "{\"id\":\"legacy\",\"thread_name\":\"Draft\"}\n",
            "{\"id\":\"legacy\",\"thread_name\":\"Weather station\"}\n",
            "{\"id\":\"legacy\""
        ),
    )
    .unwrap();
    let row = &tree(&a)[0];
    assert_eq!(row.title.as_deref(), Some("Weather station"));
    let t = read(&a, row);
    assert_eq!(t.head.cwd.as_deref(), Some(r"F:\work\garden"));
    assert_eq!(prompts(&t), ["Check the weather station."]);
    assert_eq!(t.items.len(), 3);
    let blocks = a.detail(row, call(&t, "read").0).unwrap();
    assert!(matches!(&blocks[1],Block::Output{text,..} if text=="OK"));
}

#[test]
fn skips_a_copied_prefix_without_ordinals_and_preserves_repeated_user_turns() {
    let (_dir, a) = home();
    write(&a, "base", &[meta("base"), user("Parent task")]);
    let mut h = meta("helper");
    h["payload"]["source"] = json!({"subagent":"review"});
    h["payload"]["forked_from_id"] = json!("base");
    h["payload"]["subagent_history_start_ordinal"] = json!(3);
    write(
        &a,
        "helper",
        &[
            h,
            meta("base"),
            user("Parent task"),
            event(json!({"type":"task_started"})),
            user("Review it."),
            event(json!({"type":"user_message","message":"Review it."})),
            event(json!({"type":"task_started"})),
            user("Review it."),
            event(json!({"type":"thread_rolled_back","num_turns":1})),
            json!({"type":"compacted","payload":{"message":"","replacement_history":[{"type":"message","role":"user","content":[{"type":"input_text","text":"Review summary"}]}]}}),
        ],
    );
    let helper = &tree(&a)[1];
    assert_eq!(helper.parent.as_deref(), Some("base"));
    let t = read(&a, helper);
    assert_eq!(prompts(&t), ["Review it.", "Review it."]);
    assert!(!t.items[0].superseded && t.items[1].superseded);
    assert!(
        matches!(&a.detail(helper,&t.items[2]).unwrap()[0],Block::Markdown{text,..} if text=="Review summary")
    );
}

#[test]
fn shell_descriptions_and_parsed_file_actions_use_their_own_titles() {
    let (_dir, a) = home();
    let command = |id: &str, parsed: Value| {
        event(json!({"type":"item_completed","item":{
            "type":"CommandExecution","command":["pwsh","-Command","Get-Content src/lib.rs"],
            "cwd":"F:\\work\\atlas","status":"completed","exit_code":0,"id":id,"parsed_cmd":[parsed]
        }}))
    };
    write(
        &a,
        "commands",
        &[
            meta("commands"),
            response(
                json!({"type":"function_call","call_id":"description","name":"shell_command","arguments":{
                    "command":"cargo test","description":"Check the new crop bounds","workdir":"F:\\work\\atlas"
                }}),
            ),
            command("read", json!({"type":"read","path":"src/lib.rs"})),
            command("fallback", json!({"type":"read"})),
            event(json!({"type":"item_completed","item":{
                "type":"CommandExecution","id":"search","command":["rg","width","src"],
                "parsed_cmd":[{"type":"search","query":"width","path":"src"}]
            }})),
        ],
    );
    let source = &tree(&a)[0];
    for search in [false, true] {
        let t = a.load(source, LoadOptions { tool_text: search }).unwrap();
        let description = call(&t, "description").1;
        assert_eq!(description.title, "Check the new crop bounds");
        assert_eq!(description.subtitle.as_deref(), Some("cargo test"));
        let read = call(&t, "read").1;
        assert_eq!(read.kind, ToolKind::Read);
        assert_eq!(read.title, "src/lib.rs");
        assert_eq!(read.subtitle, None);
        let fallback = call(&t, "fallback").1;
        assert_eq!(fallback.kind, ToolKind::Shell);
        assert_eq!(fallback.title, "Get-Content src/lib.rs");
        assert_eq!(fallback.subtitle, None);
        let search = call(&t, "search").1;
        assert_eq!(search.kind, ToolKind::Search);
        assert_eq!(search.title, "width");
        assert_eq!(search.subtitle.as_deref(), Some("src"));
    }
}
