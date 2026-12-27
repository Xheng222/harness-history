use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

use hh_claude::Claude;
use hh_core::*;
use serde_json::Value;
use serde_json::json;
use tempfile::TempDir;

const PROJECT: &str = "projects/F--demo";

struct Home {
    dir: TempDir,
    adapter: Claude,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let adapter = Claude::new(dir.path().to_owned());
        Self { dir, adapter }
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn thread(&self, name: &str, records: &[Value]) {
        let lines: String = records.iter().map(|record| format!("{record}\n")).collect();
        self.write(&format!("{PROJECT}/{name}.jsonl"), &lines);
    }

    fn source(&self, id: &str) -> Source {
        let mut sources = self.adapter.discover().unwrap().into_iter();
        sources.find(|source| source.id == id).unwrap()
    }

    fn load(&self, id: &str) -> Transcript {
        let options = LoadOptions::default();
        self.adapter.load(&self.source(id), options).unwrap()
    }

    fn detail(&self, id: &str, call: &str) -> Vec<Block> {
        let transcript = self.load(id);
        let item = transcript
            .items
            .iter()
            .find(|item| matches!(&item.body, Body::Tool(tool) if tool.call_id == call));
        let source = self.source(id);
        self.adapter.detail(&source, item.unwrap()).unwrap()
    }
}

/// A record one minute after the previous one, named by its position.
fn chain(records: impl IntoIterator<Item = Value>) -> Vec<Value> {
    let mut previous = Value::Null;
    let records = records.into_iter().enumerate();
    records
        .map(|(index, mut record)| {
            let id = json!(format!("r{index}"));
            let parent = std::mem::replace(&mut previous, id.clone());
            let fields = record.as_object_mut().unwrap();
            fields.insert("uuid".into(), id);
            fields.entry("parentUuid").or_insert(parent);
            let at = format!("2026-05-01T10:{index:02}:00.000Z");
            fields.entry("timestamp").or_insert(json!(at));
            record
        })
        .collect()
}

fn with(mut record: Value, fields: Value) -> Value {
    let Value::Object(fields) = fields else {
        panic!("expected an object")
    };
    record.as_object_mut().unwrap().extend(fields);
    record
}

fn user(content: impl Into<Value>) -> Value {
    json!({"type": "user", "message": {"role": "user", "content": content.into()}})
}

fn reply(text: &str) -> Value {
    json!({"type": "assistant", "message": {"content": [{"type": "text", "text": text}]}})
}

fn call(id: &str, name: &str, input: Value) -> Value {
    let part = json!({"type": "tool_use", "id": id, "name": name, "input": input});
    json!({"type": "assistant", "message": {"content": [part]}})
}

fn result(id: &str, content: impl Into<Value>) -> Value {
    json!({"type": "tool_result", "tool_use_id": id, "content": content.into()})
}

fn superseded(transcript: &Transcript) -> Vec<&str> {
    let left = transcript.items.iter().filter(|item| item.superseded);
    left.filter_map(|item| match &item.body {
        Body::Prompt(prompt) => Some(prompt.text.as_str()),
        Body::Reply { text } => Some(text.as_str()),
        _ => None,
    })
    .collect()
}

#[test]
fn a_branch_keeps_its_direct_origin_without_needing_the_original_files() {
    let home = Home::new();
    let copied = |id: &str| json!({"forkedFrom":{"sessionId":id,"messageUuid":"old"}});
    let rows = chain([
        json!({"type":"api-request-route"}),
        with(user("Original"), copied("parent")),
        with(reply("Reply"), copied("parent")),
        user("New question"),
    ]);
    home.thread("branch", &rows);
    let transcript = home.load("branch");
    assert_eq!(transcript.head.forked_from.as_deref(), Some("parent"));
    assert_eq!(transcript.items.len(), 3);
    assert!(home.source("branch").base.is_none());

    home.thread("branch/subagents/agent-task", &rows);
    assert_eq!(home.load("branch/agent-task").head.forked_from, None);
}

#[test]
fn malformed_and_internal_references_leave_messages_intact() {
    let home = Home::new();
    let rows = chain([
        json!({"type":"unknown", "forkedFrom":{"sessionId":"other"}}),
        with(user("First"), json!({"forkedFrom": "broken"})),
        with(reply("Reply"), json!({"forkedFrom": {"sessionId": "main"}})),
        with(
            user("Side"),
            json!({"isSidechain": true, "forkedFrom": {"sessionId": "other"}}),
        ),
        with(user("Last"), json!({"parentUuid":"r0","sessionId":"other"})),
    ]);
    home.thread("main", &rows);
    let transcript = home.load("main");
    assert_eq!(transcript.head.forked_from, None);
    assert_eq!(transcript.items.len(), 3);
}

#[test]
fn a_session_owns_only_files_with_its_exact_name() {
    let home = Home::new();
    for session in ["one", "one2", "x", "x.jsonl"] {
        home.thread(session, &chain([user("Hi")]));
    }
    home.write(&format!("{PROJECT}/one/tool-results/a.txt"), "");
    home.write("todos/one.json", "");
    home.write("todos/one-agent-one.json", "");
    home.write("todos/one2.json", "");
    home.write("todos/one2-agent-one2.json", "");
    home.write("tasks/one/1.json", "");
    home.write("file-history/one", "");
    home.write("debug/one.txt", "");

    let footprint = |id| -> HashSet<PathBuf> {
        let paths = home.adapter.footprint(&[&home.source(id)]).unwrap();
        paths.into_iter().collect()
    };
    let own = |paths: &[&str]| paths.iter().map(PathBuf::from).collect::<HashSet<_>>();
    let expected = own(&[
        "projects/F--demo/one.jsonl",
        "projects/F--demo/one",
        "tasks/one",
        "debug/one.txt",
        "todos/one.json",
        "todos/one-agent-one.json",
    ]);
    assert_eq!(footprint("one"), expected);
    assert_eq!(
        footprint("x.jsonl"),
        own(&["projects/F--demo/x.jsonl.jsonl"])
    );
}

#[test]
fn live_sessions_are_known_without_their_threads() {
    let home = Home::new();
    let running = |pid: u32, session| json!({"pid": pid, "sessionId": session}).to_string();
    home.write("sessions/1.json", &running(std::process::id(), "open"));
    home.write("sessions/2.json", &running(u32::MAX - 3, "killed"));
    assert_eq!(home.adapter.live().unwrap(), HashSet::from(["open".into()]));

    // Not knowing is not the same as nothing being open.
    home.write(
        &format!("sessions/{}.json", std::process::id()),
        "{\"pid\":",
    );
    assert!(home.adapter.live().is_err());
    let unreadable = Home::new();
    unreadable.write("sessions", "");
    assert!(unreadable.adapter.live().is_err());
}

#[test]
fn an_agent_without_its_main_thread_keeps_its_conversation() {
    let home = Home::new();
    let records = [user("Find the parser"), reply("It is in a.rs")];
    let sidechain = json!({"isSidechain": true, "sessionId": "gone"});
    let records = records.map(|record| with(record, sidechain.clone()));
    home.thread("agent-a1", &chain(records));

    let source = home.source("gone/agent-a1");
    assert_eq!((&source.session, &source.parent), (&source.id, &None));
    assert!(source.agent.is_some());
    let transcript = home.load("gone/agent-a1");
    let [prompt, answer] = transcript.items.as_slice() else {
        panic!("expected two items")
    };
    assert!(matches!(&prompt.body, Body::Prompt(prompt) if prompt.author == Author::Agent));
    assert!(matches!(answer.body, Body::Reply { .. }));
}

#[test]
fn a_main_thread_leaves_out_the_conversation_of_an_agent() {
    let home = Home::new();
    let sidechain = json!({"isSidechain": true, "parentUuid": null});
    home.thread(
        "s",
        &chain([
            user("First"),
            with(user("Task"), sidechain),
            with(reply("Done"), json!({"isSidechain": true})),
            with(reply("All done"), json!({"parentUuid": "r0"})),
        ]),
    );
    let transcript = home.load("s");
    assert_eq!(transcript.items.len(), 2);
    assert_eq!(superseded(&transcript), [""; 0]);
}

#[test]
fn only_a_prompt_on_an_answered_record_is_a_rewind() {
    let home = Home::new();
    let progress = || json!({"type": "progress", "data": {}});
    let boundary = json!({
        "type": "system", "subtype": "compact_boundary",
        "parentUuid": null, "logicalParentUuid": "r2",
    });
    home.thread(
        "linear",
        &chain([
            user("A"),
            progress(),
            reply("B"),
            boundary,
            progress(),
            user("C"),
        ]),
    );
    assert_eq!(superseded(&home.load("linear")), [""; 0]);

    let lost = json!({"parentUuid": "lost"});
    home.thread(
        "lost",
        &chain([user("A"), reply("B"), with(user("C"), lost)]),
    );
    assert_eq!(superseded(&home.load("lost")), [""; 0]);

    let back = json!({"parentUuid": "r1"});
    home.thread(
        "rewound",
        &chain([
            user("A"),
            progress(),
            user("B"),
            reply("C"),
            with(user("D"), back),
        ]),
    );
    assert_eq!(superseded(&home.load("rewound")), ["B", "C"]);

    let start = json!({"parentUuid": null});
    home.thread(
        "restarted",
        &chain([user("A"), reply("B"), with(user("C"), start)]),
    );
    assert_eq!(superseded(&home.load("restarted")), ["A", "B"]);
}

#[test]
fn a_call_shows_the_images_of_its_own_result() {
    let home = Home::new();
    let image = |media_type: &str, data: &str| {
        let source = json!({"type": "base64", "media_type": media_type, "data": data});
        json!({"type": "image", "source": source})
    };
    let results = json!([
        result("t1", json!([image("image/png", "AAAA")])),
        result(
            "t2",
            json!([image("image/gif", "AQEB"), image("image/webp", "AgIC")])
        ),
        image("image/jpeg", "AwMD"),
    ]);
    let shot = |id| call(id, "mcp__browser__shot", json!({}));
    home.thread(
        "s",
        &chain([user("Look"), shot("t1"), shot("t2"), user(results)]),
    );

    let source = home.source("s");
    let decode = |blob: &BlobRef| {
        let blob = home.adapter.blob(&source, blob).unwrap();
        (blob.media_type, blob.bytes[0])
    };
    let images = |id| -> Vec<(String, u8)> {
        let blocks = home.detail("s", id).into_iter();
        let images = blocks.filter_map(|block| match block {
            Block::Image(blob) => Some(decode(&blob)),
            _ => None,
        });
        images.collect()
    };
    assert_eq!(images("t1"), [("image/png".into(), 0)]);
    assert_eq!(
        images("t2"),
        [("image/gif".into(), 1), ("image/webp".into(), 2)]
    );

    let transcript = home.load("s");
    let Body::Prompt(prompt) = &transcript.items.last().unwrap().body else {
        panic!("expected a prompt")
    };
    let sent: Vec<_> = prompt.images.iter().map(decode).collect();
    assert_eq!(sent, [("image/jpeg".into(), 3)]);
}

#[test]
fn late_results_and_repeated_errors_are_activity() {
    let home = Home::new();
    let late = json!({"timestamp": "2026-05-01T12:00:00.000Z"});
    let run = call("t1", "Bash", json!({"command": "make"}));
    let done = with(user(json!([result("t1", "ok")])), late.clone());
    let summary = json!({
        "type": "system", "subtype": "stop_hook_summary",
        "timestamp": "2026-05-01T13:00:00.000Z",
    });
    home.thread("result", &chain([user("Build"), run, done, summary]));
    let retry = json!({"type": "system", "subtype": "api_error", "error": {"message": "busy"}});
    home.thread(
        "retry",
        &chain([user("Build"), retry.clone(), with(retry, late)]),
    );

    let noon = text::millis("2026-05-01T12:00:00.000Z");
    for id in ["result", "retry"] {
        let transcript = home.load(id);
        assert_eq!(transcript.items.len(), 2);
        assert_eq!(transcript.head.updated_at, noon, "{id}");
    }
}

#[test]
fn only_applied_edits_are_counted() {
    let home = Home::new();
    let write = |id| {
        call(
            id,
            "Write",
            json!({"file_path": "a.txt", "content": "1\n2\n"}),
        )
    };
    let failed = with(result("failed", "No space left"), json!({"is_error": true}));
    home.thread(
        "s",
        &chain([
            user("Write"),
            write("done"),
            user(json!([result("done", "ok")])),
            write("failed"),
            user(json!([failed])),
            write("pending"),
        ]),
    );
    let added = Delta {
        added: 2,
        removed: 0,
    };
    assert_eq!(Summary::of(&home.load("s")).delta, added);
    for id in ["done", "failed", "pending"] {
        let blocks = home.detail("s", id);
        assert!(
            matches!(&blocks[0], Block::Diff(diff) if diff.delta() == added),
            "{id}"
        );
    }
}

#[test]
fn saved_output_is_read_from_the_home_of_the_adapter() {
    let home = Home::new();
    let saved = |id: &str, path: &str| {
        let outcome = json!({"stdout": "recorded", "persistedOutputPath": path});
        let result = user(json!([result(id, "preview")]));
        [
            call(id, "Bash", json!({"command": "ls"})),
            with(result, json!({"toolUseResult": outcome})),
        ]
    };
    let records = [
        saved(
            "windows",
            r"D:\old\.claude\projects\D--old\s1\tool-results\a.txt",
        ),
        saved(
            "unix",
            "/home/me/.claude/projects/-old/s1/tool-results/a.txt",
        ),
        saved(
            "missing",
            "/home/me/.claude/projects/-old/s1/tool-results/b.txt",
        ),
        saved(
            "other",
            "/home/me/.claude/projects/-old/s2/tool-results/a.txt",
        ),
        saved("outside", "/s1/../../../secret.txt"),
        saved("drive", r"C:\s1\C:\secret.txt"),
    ];
    let records = chain(records.into_iter().flatten());
    home.write(&format!("{PROJECT}/s1/tool-results/a.txt"), "everything");
    home.write(&format!("{PROJECT}/s2/tool-results/a.txt"), "");
    home.write("secret.txt", "");
    home.thread("s1", &records);
    home.thread("s1/subagents/agent-new", &records);
    let old = records.iter().cloned();
    let old = old.map(|record| with(record, json!({"sessionId": "s1", "isSidechain": true})));
    home.thread("agent-old", &old.collect::<Vec<_>>());

    let output = |text: &str| Block::Output {
        role: Role::Output,
        text: text.into(),
    };
    let file = Block::File {
        path: home.dir.path().join(PROJECT).join("s1/tool-results/a.txt"),
        bytes: Some(10),
    };
    for thread in ["s1", "s1/agent-new", "s1/agent-old"] {
        for id in ["windows", "unix"] {
            let blocks = home.detail(thread, id);
            assert_eq!(
                blocks[1..],
                [output("preview"), file.clone()],
                "{thread} {id}"
            );
        }
        for id in ["missing", "other", "outside", "drive"] {
            let blocks = home.detail(thread, id);
            let recorded = [output("preview"), output("recorded")];
            assert_eq!(blocks[1..], recorded, "{thread} {id}");
        }
    }
}

#[test]
fn splits_tokens_by_what_they_cost() {
    let home = Home::new();
    let answer = |id: &str, model: &str, speed: &str, output: u64| {
        json!({"type": "assistant", "message": {
            "id": id, "model": model, "content": [{"type": "text", "text": id}],
            "usage": {
                "input_tokens": 10, "cache_read_input_tokens": 100, "output_tokens": output,
                "cache_creation_input_tokens": 30, "speed": speed,
                "cache_creation": {
                    "ephemeral_5m_input_tokens": 20, "ephemeral_1h_input_tokens": 10
                }
            }
        }})
    };
    let failed = json!({"type": "assistant", "message": {
        "id": "none", "model": "<synthetic>", "content": [],
        "usage": {"input_tokens": 0, "output_tokens": 0}
    }});
    home.thread(
        "a",
        &chain([
            user("Compare the two maps"),
            answer("one", "large", "standard", 1),
            answer("one", "large", "standard", 5),
            answer("two", "large", "standard", 7),
            answer("three", "large", "fast", 2),
            answer("four", "small", "standard", 3),
            failed,
        ]),
    );
    let transcript = home.load("a");
    let mut shares: Vec<_> = transcript
        .spending
        .shares()
        .iter()
        .map(|share| {
            let Request {
                model,
                fast,
                usage,
                hour_write,
            } = &share.sum;
            (
                &**model,
                *fast,
                usage.output,
                usage.cache_write,
                *hour_write,
            )
        })
        .collect();
    shares.sort();
    assert_eq!(
        shares,
        [
            ("large", false, 12, 60, 20),
            ("large", true, 2, 30, 10),
            ("small", false, 3, 30, 10),
        ]
    );
    assert_eq!(transcript.spending.total(), transcript.head.usage);
}
