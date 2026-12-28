use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

use hh_antigravity::Antigravity;
use hh_core::blob::Blob;
use hh_core::*;
use rusqlite::Connection;
use serde_json::Value;
use serde_json::json;
use tempfile::TempDir;

const PIXEL_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

struct Home {
    dir: TempDir,
    adapter: Antigravity,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let adapter = Antigravity::new(dir.path().to_owned());
        Self { dir, adapter }
    }

    fn write(&self, rel: &str, bytes: impl AsRef<[u8]>) {
        let path = self.dir.path().join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn db_path(&self, id: &str) -> PathBuf {
        let path = self
            .dir
            .path()
            .join("conversations")
            .join(format!("{id}.db"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        path
    }

    fn create_conversation_db(&self, id: &str) -> Connection {
        let con = Connection::open(self.db_path(id)).unwrap();
        con.execute_batch(
            "CREATE TABLE IF NOT EXISTS trajectory_metadata_blob (idx INTEGER PRIMARY KEY, data \
             BLOB);
             CREATE TABLE IF NOT EXISTS gen_metadata (idx INTEGER PRIMARY KEY, data BLOB);
             CREATE TABLE IF NOT EXISTS steps (
                 idx INTEGER PRIMARY KEY,
                 step_type INTEGER NOT NULL,
                 status INTEGER NOT NULL,
                 step_format INTEGER NOT NULL DEFAULT 0,
                 metadata BLOB,
                 step_payload BLOB
             );",
        )
        .unwrap();
        con
    }

    fn write_jsonl(&self, id: &str, filename: &str, lines: &[Value]) {
        let content: String = lines.iter().map(|line| format!("{line}\n")).collect();
        self.write(
            &format!("brain/{id}/.system_generated/logs/{filename}"),
            content,
        );
    }

    fn source(&self, id: &str) -> Source {
        self.adapter
            .discover()
            .unwrap()
            .into_iter()
            .find(|s| s.id == id)
            .unwrap()
    }

    fn load(&self, id: &str) -> Transcript {
        self.adapter
            .load(&self.source(id), LoadOptions { tool_text: true })
            .unwrap()
    }
}

fn encode_varint(mut n: u64, out: &mut Vec<u8>) {
    loop {
        let mut b = (n & 0x7f) as u8;
        n >>= 7;
        if n != 0 {
            b |= 0x80;
        }
        out.push(b);
        if n == 0 {
            break;
        }
    }
}

fn pb_varint(field: u32, value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    encode_varint(u64::from(field) << 3, &mut out);
    encode_varint(value, &mut out);
    out
}

fn pb_bytes(field: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    encode_varint((u64::from(field) << 3) | 2, &mut out);
    encode_varint(payload.len() as u64, &mut out);
    out.extend_from_slice(payload);
    out
}

fn pb_msg(parts: &[Vec<u8>]) -> Vec<u8> {
    parts.iter().flatten().copied().collect()
}

fn pb_timestamp(secs: u64, nanos: u64) -> Vec<u8> {
    pb_msg(&[pb_varint(1, secs), pb_varint(2, nanos)])
}

fn pb_trajectory_meta(workspace_uri: &str, started_secs: u64) -> Vec<u8> {
    let ws = pb_msg(&[pb_bytes(1, workspace_uri.as_bytes())]);
    pb_msg(&[
        pb_bytes(1, &ws),
        pb_bytes(2, &pb_timestamp(started_secs, 0)),
    ])
}

fn pb_usage(
    model_id: u64,
    input: u64,
    output: u64,
    cache_write: u64,
    cache_read: u64,
    reasoning: u64,
    response_id: &str,
) -> Vec<u8> {
    pb_msg(&[
        pb_varint(1, model_id),
        pb_varint(2, input),
        pb_varint(3, output),
        pb_varint(4, cache_write),
        pb_varint(5, cache_read),
        pb_varint(9, reasoning),
        pb_bytes(11, response_id.as_bytes()),
    ])
}

fn pb_gen_metadata(
    cascade_id: &str,
    root_cascade_id: &str,
    source: &str,
    model_name: &str,
    usage: &[u8],
) -> Vec<u8> {
    let kv = |k: &str, v: &str| {
        pb_bytes(
            20,
            &pb_msg(&[pb_bytes(1, k.as_bytes()), pb_bytes(2, v.as_bytes())]),
        )
    };
    let inner = pb_msg(&[
        pb_bytes(4, usage),
        pb_bytes(19, model_name.as_bytes()),
        kv("cascade_id", cascade_id),
        kv("root_cascade_id", root_cascade_id),
        kv("trajectory_source", source),
    ]);
    pb_msg(&[pb_bytes(1, &inner)])
}

fn pb_step_meta(secs: u64, model_name: &str, usage: &[u8]) -> Vec<u8> {
    let model_msg = pb_msg(&[pb_bytes(12, model_name.as_bytes())]);
    pb_msg(&[
        pb_bytes(1, &pb_timestamp(secs, 0)),
        pb_bytes(9, usage),
        pb_bytes(24, &model_msg),
    ])
}

fn pb_planner_payload(
    reply: &str,
    thinking: &str,
    thinking_secs: u64,
    tools: &[(&str, &str, Value)],
) -> Vec<u8> {
    let mut parts = vec![
        pb_bytes(1, reply.as_bytes()),
        pb_bytes(3, thinking.as_bytes()),
        pb_bytes(11, &pb_msg(&[pb_varint(1, thinking_secs)])),
    ];
    for (id, name, args) in tools {
        let tc = pb_msg(&[
            pb_bytes(1, id.as_bytes()),
            pb_bytes(2, name.as_bytes()),
            pb_bytes(3, args.to_string().as_bytes()),
        ]);
        parts.push(pb_bytes(7, &tc));
    }
    pb_msg(&[pb_bytes(20, &pb_msg(&parts))])
}

fn pb_invoke_subagent_payload(children: &[(&str, &str, &str)]) -> Vec<u8> {
    let mut parts = Vec::new();
    for (_, role, prompt) in children {
        let spec = pb_msg(&[pb_bytes(2, role.as_bytes()), pb_bytes(3, prompt.as_bytes())]);
        parts.push(pb_bytes(9, &spec));
    }
    for (cid, _, _) in children {
        let res = pb_msg(&[pb_bytes(1, cid.as_bytes())]);
        parts.push(pb_bytes(10, &res));
    }
    pb_msg(&[pb_bytes(143, &pb_msg(&parts))])
}

fn create_summaries_db(home: &Home, rows: &[(&str, &str, &str, i64, &str, &str)]) {
    let path = home.dir.path().join("conversation_summaries.db");
    let con = Connection::open(&path).unwrap();
    con.execute_batch(
        "CREATE TABLE IF NOT EXISTS conversation_summaries (
             conversation_id TEXT PRIMARY KEY,
             title TEXT,
             status TEXT,
             not_fully_idle INTEGER,
             parent_conversation_id TEXT,
             agent_name TEXT
         );",
    )
    .unwrap();
    for (id, title, status, busy, parent, agent) in rows {
        con.execute(
            "INSERT INTO conversation_summaries (conversation_id, title, status, not_fully_idle, \
             parent_conversation_id, agent_name) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            (*id, *title, *status, *busy, *parent, *agent),
        )
        .unwrap();
    }
}

#[test]
fn discovers_sessions_annotations_and_subagent_hierarchies() {
    let home = Home::new();
    let root = "11111111-1111-1111-1111-111111111111";
    let sub_file = "22222222-2222-2222-2222-222222222222";
    let swarm_child = "33333333-3333-3333-3333-333333333333";
    let db_child = "44444444-4444-4444-4444-444444444444";
    let root_hint_child = "55555555-5555-5555-5555-555555555555";
    let orphan = "66666666-6666-6666-6666-666666666666";

    let root_db = home.create_conversation_db(root);
    root_db
        .execute(
            "INSERT INTO steps (idx, step_type, status, step_payload) VALUES (1, 127, 3, ?)",
            [pb_invoke_subagent_payload(&[(
                db_child,
                "Code Reviewer",
                "Audit parser edge cases",
            )])],
        )
        .unwrap();
    drop(root_db);

    for id in [sub_file, swarm_child, db_child, orphan] {
        drop(home.create_conversation_db(id));
    }

    let hint_db = home.create_conversation_db(root_hint_child);
    hint_db
        .execute(
            "INSERT INTO gen_metadata (idx, data) VALUES (0, ?)",
            [pb_gen_metadata(
                root_hint_child,
                root,
                "CORTEX_TRAJECTORY_SOURCE_CLI",
                "Gemini 4 Neon (High)",
                &[],
            )],
        )
        .unwrap();
    drop(hint_db);

    // Subagent linked via subagents/*.json (nested under db_child -> tests
    // multi-level root).
    home.write(
        &format!("brain/{db_child}/.system_generated/subagents/{sub_file}.json"),
        json!({
            "conversationId": sub_file,
            "subagentDescriptor": { "role": "Test Runner" }
        })
        .to_string(),
    );
    // Swarm worker linked via swarm/members.json.
    home.write(
        &format!("brain/{root}/.system_generated/swarm/members.json"),
        json!({
            "members": {
                "verifier": { "conversation_id": swarm_child, "role": "Verifier" }
            }
        })
        .to_string(),
    );
    // Annotation with octal UTF-8 title and archived flag overrides summary title.
    home.write(
        &format!("annotations/{root}.pbtxt"),
        "title:\"\\346\\265\\213\\350\\257\\225 \\\"Antigravity\\\"\"\narchived: true\n",
    );
    create_summaries_db(
        &home,
        &[
            (
                root,
                "Fallback summary title",
                "CASCADE_RUN_STATUS_IDLE",
                0,
                "",
                "",
            ),
            (
                orphan,
                "Standalone summary",
                "CASCADE_RUN_STATUS_IDLE",
                0,
                "missing-root",
                "",
            ),
        ],
    );

    let sources = home.adapter.discover().unwrap();
    let by_id = |id: &str| sources.iter().find(|s| s.id == id).unwrap();

    let s_root = by_id(root);
    assert_eq!(s_root.session, root);
    assert_eq!(s_root.parent, None);
    assert_eq!(s_root.title.as_deref(), Some("测试 \"Antigravity\""));
    assert!(s_root.archived);

    let s_db_child = by_id(db_child);
    assert_eq!(s_db_child.session, root);
    assert_eq!(s_db_child.parent.as_deref(), Some(root));
    assert_eq!(
        s_db_child.agent,
        Some(Agent {
            kind: Some("Code Reviewer".into()),
            task: Some("Audit parser edge cases".into()),
        })
    );

    // Grandchild resolves its session all the way to `root`.
    let s_grand = by_id(sub_file);
    assert_eq!(s_grand.session, root);
    assert_eq!(s_grand.parent.as_deref(), Some(db_child));
    assert_eq!(
        s_grand.agent.as_ref().and_then(|a| a.kind.as_deref()),
        Some("Test Runner")
    );

    let s_swarm = by_id(swarm_child);
    assert_eq!(s_swarm.session, root);
    assert_eq!(s_swarm.parent.as_deref(), Some(root));
    assert_eq!(
        s_swarm.agent,
        Some(Agent {
            kind: Some("Verifier".into()),
            task: Some("@verifier".into()),
        })
    );

    let s_hint = by_id(root_hint_child);
    assert_eq!(s_hint.session, root);
    assert_eq!(s_hint.parent.as_deref(), Some(root));

    let s_orphan = by_id(orphan);
    assert_eq!(s_orphan.session, orphan);
    assert_eq!(s_orphan.parent, None);
    assert_eq!(s_orphan.title.as_deref(), Some("Standalone summary"));
}

#[test]
fn loads_jsonl_transcript_usage_tools_details_and_images() {
    let home = Home::new();
    let id = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
    let child_id = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";

    // Write image + saved truncated output inside `brain/<id>/`.
    let png_bytes = Blob::decode("image/png", PIXEL_PNG).unwrap().bytes;
    home.write(&format!("brain/{id}/.user_uploaded/shot.png"), &png_bytes);
    home.write(
        &format!("brain/{id}/.system_generated/steps/4/output.txt"),
        "full saved output line 1\nfull saved output line 2\n",
    );

    // Populate SQLite metadata, usage (with duplicate response_id across tables),
    // and planner thinking duration.
    let con = home.create_conversation_db(id);
    con.execute(
        "INSERT INTO trajectory_metadata_blob (idx, data) VALUES (0, ?)",
        [pb_trajectory_meta("file:///F:/demo/atlas", 1_770_000_000)],
    )
    .unwrap();
    let usage1 = pb_usage(1532, 1000, 300, 200, 5000, 120, "resp-1");
    con.execute(
        "INSERT INTO gen_metadata (idx, data) VALUES (0, ?)",
        [pb_gen_metadata(
            id,
            id,
            "CORTEX_TRAJECTORY_SOURCE_ACP",
            "Gemini 4 Neon (XHigh)",
            &usage1,
        )],
    )
    .unwrap();
    con.execute(
        "INSERT INTO steps (idx, step_type, status, metadata, step_payload) VALUES (1, 15, 3, ?, \
         ?)",
        (
            pb_step_meta(1_770_000_010, "Gemini 4 Neon (XHigh)", &usage1),
            pb_planner_payload("", "", 4, &[]),
        ),
    )
    .unwrap();
    drop(con);

    let img_uri = format!("file:///C:/other-machine/brain/{id}/.user_uploaded/shot.png");
    home.write_jsonl(
        id,
        "transcript_full.jsonl",
        &[
            json!({
                "step_index": 0,
                "type": "USER_INPUT",
                "created_at": "2026-05-01T10:00:00Z",
                "content": concat!(
                    "<USER_REQUEST>\n<user_request>\nCheck the parser\n</user_request>\n",
                    "<t3_code_instructions>internal</t3_code_instructions>\n</USER_REQUEST>\n",
                    "<ADDITIONAL_METADATA>meta</ADDITIONAL_METADATA>",
                ),
                "media": [{"uri": img_uri, "mime_type": "image/png"}]
            }),
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-05-01T10:00:05Z",
                "model": "gemini-4-neon-xhigh",
                "thinking": "Let me inspect and edit the file.",
                "input_tokens": 1000,
                "cache_read_tokens": 5000,
                "output_tokens": 300,
                "tool_calls": [
                    {
                        "name": "read_file",
                        "args": {"Path": "src/lib.rs", "StartLine": 1, "EndLine": 20}
                    },
                    {
                        "name": "edit_file",
                        "args": {
                            "Path": "src/lib.rs",
                            "Target": "true",
                            "Replacement": "false"
                        }
                    },
                    {
                        "name": "run_command",
                        "args": {
                            "CommandLine": "cargo test",
                            "toolSummary": "Run unit tests"
                        }
                    },
                    {
                        "name": "invoke_subagent",
                        "args": {
                            "Role": "Researcher",
                            "TypeName": "research",
                            "Prompt": "Survey config"
                        }
                    }
                ]
            }),
            json!({
                "step_index": 2,
                "type": "GENERIC",
                "status": "DONE",
                "created_at": "2026-05-01T10:00:06Z",
                "content": "Created At: 2026-05-01T10:00:05Z\nCompleted At: 2026-05-01T10:00:06.250Z\nShowing lines 1-2 of 2\nfn main() {}\n"
            }),
            json!({
                "step_index": 3,
                "type": "GENERIC",
                "status": "DONE",
                "created_at": "2026-05-01T10:00:07Z",
                "content": "Edited src/lib.rs"
            }),
            json!({
                "step_index": 4,
                "type": "GENERIC",
                "status": "DONE",
                "created_at": "2026-05-01T10:00:09Z",
                "content": "truncated output preview"
            }),
            json!({
                "step_index": 5,
                "type": "GENERIC",
                "status": "DONE",
                "created_at": "2026-05-01T10:00:10Z",
                "content": format!("Started subagent with conversationId: {child_id}")
            }),
            json!({
                "step_index": 6,
                "type": "CHECKPOINT",
                "created_at": "2026-05-01T10:00:12Z",
                "content": "# Context summary\nEverything compiled."
            }),
            json!({
                "step_index": 7,
                "type": "SYSTEM_MESSAGE",
                "created_at": "2026-05-01T10:00:14Z",
                "content": "Notice:\n\n<SYSTEM_MESSAGE>\n[Message] timestamp=2026-05-01T10:00:14Z sender=s1/task-9 priority=HIGH content=Task id \"s1/task-9\" finished with result:\nexit 0\n</SYSTEM_MESSAGE>"
            }),
            // Uncheckpointed step (idx 8 not in DB) contributes JSONL token fallback
            // and tests model switching.
            json!({
                "step_index": 8,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-05-01T10:00:20Z",
                "model": "gemini-4-hydrogen-high",
                "input_tokens": 500,
                "cache_read_tokens": 1000,
                "output_tokens": 80,
                "content": "All checks passed."
            }),
            json!({
                "step_index": 9,
                "type": "ERROR_MESSAGE",
                "created_at": "2026-05-01T10:00:25Z",
                "error": "Rate limit exceeded"
            }),
        ],
    );

    let source = home.source(id);
    assert!(source.path.ends_with("transcript_full.jsonl"));
    let transcript = home.load(id);

    assert_eq!(transcript.head.cwd.as_deref(), Some("F:\\demo\\atlas"));
    assert_eq!(transcript.head.client.as_deref(), Some("acp"));
    assert_eq!(
        transcript.head.models,
        vec!["gemini-4-neon-xhigh", "gemini-4-hydrogen-high"]
    );
    // Usage deduplicated resp-1 once (1000/5000/200/300/120) + uncheckpointed step
    // 8 (500/1000/0/80/0).
    assert_eq!(transcript.head.usage, transcript.spending.total());
    assert_eq!(
        transcript.head.usage,
        Usage {
            input: 1500,
            cache_read: 6000,
            cache_write: 200,
            output: 380,
            reasoning: 120,
        }
    );

    // Prompt stripped envelopes and resolved image dimensions safely across machine
    // paths.
    let Body::Prompt(prompt) = &transcript.items[0].body else {
        panic!("expected prompt first");
    };
    assert_eq!(prompt.text, "Check the parser");
    assert_eq!(prompt.author, Author::User);
    assert_eq!(prompt.images.len(), 1);
    assert_eq!(prompt.images[0].size, Some((1, 1)));
    let loaded_blob = home.adapter.blob(&source, &prompt.images[0]).unwrap();
    assert_eq!(loaded_blob.bytes, png_bytes);

    // Thinking carries thinking_ms from SQLite.
    assert!(matches!(
        &transcript.items[1].body,
        Body::Thinking { text, ms: Some(4000) } if text == "Let me inspect and edit the file."
    ));

    // Verify tool calls and lazy detail blocks.
    let tools: Vec<(&Item, &ToolCall)> = transcript
        .items
        .iter()
        .filter_map(|item| match &item.body {
            Body::Tool(call) => Some((item, call)),
            _ => None,
        })
        .collect();
    assert_eq!(tools.len(), 4);
    assert_eq!(tools[0].1.kind, ToolKind::Read);
    assert_eq!(tools[0].1.subtitle.as_deref(), Some("1–20"));
    assert_eq!(tools[0].1.ms, Some(1250));
    let read_blocks = home.adapter.detail(&source, tools[0].0).unwrap();
    assert!(matches!(
        read_blocks.as_slice(),
        [Block::Code { lang: Some(l), text, .. }] if l == "rs" && text == "fn main() {}\n"
    ));

    // Native string `"true"` -> `"false"` stayed strings and produced a diff.
    assert_eq!(
        tools[1].1.delta,
        Some(Delta {
            added: 1,
            removed: 1
        })
    );
    let edit_blocks = home.adapter.detail(&source, tools[1].0).unwrap();
    assert!(matches!(edit_blocks.as_slice(), [Block::Diff(_)]));

    // Truncated command output attaches `steps/4/output.txt` as `Block::File`.
    let cmd_blocks = home.adapter.detail(&source, tools[2].0).unwrap();
    assert!(
        cmd_blocks
            .iter()
            .any(|b| matches!(b, Block::File { path, .. } if path.ends_with("output.txt")))
    );

    // Subagent invocation captured child conversation UUID.
    assert_eq!(tools[3].1.child.as_deref(), Some(child_id));

    // Compaction and background notices expand on demand.
    let compaction = transcript
        .items
        .iter()
        .find(|i| matches!(&i.body, Body::Notice(n) if n.kind == NoticeKind::Compaction))
        .unwrap();
    let cp_blocks = home.adapter.detail(&source, compaction).unwrap();
    assert!(matches!(
        cp_blocks.as_slice(),
        [Block::Markdown { text, .. }] if text.contains("Everything compiled.")
    ));

    let bg = transcript
        .items
        .iter()
        .find(|i| matches!(&i.body, Body::Notice(n) if n.kind == NoticeKind::Background))
        .unwrap();
    let bg_blocks = home.adapter.detail(&source, bg).unwrap();
    assert!(matches!(
        bg_blocks.as_slice(),
        [Block::Output { text, .. }] if text.contains("exit 0")
    ));

    // Model switch and final error notice are present.
    assert!(transcript.items.iter().any(|i| matches!(
        &i.body,
        Body::Notice(n) if n.kind == NoticeKind::Setting && n.text == "gemini-4-hydrogen-high"
    )));
    assert!(transcript.items.iter().any(|i| matches!(
        &i.body,
        Body::Notice(n) if n.kind == NoticeKind::Error && n.text == "Rate limit exceeded"
    )));
}

#[test]
fn falls_back_to_compact_jsonl_and_sqlite_steps() {
    let home = Home::new();

    // Case 1: only compact `transcript.jsonl` (stringified JSON arguments).
    let compact_id = "cccccccc-cccc-cccc-cccc-cccccccccccc";
    drop(home.create_conversation_db(compact_id));
    home.write_jsonl(
        compact_id,
        "transcript.jsonl",
        &[
            json!({"step_index": 0, "type": "USER_INPUT", "content": "Run check"}),
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "tool_calls": [{
                    "name": "run_command",
                    "args": {
                        "CommandLine": "\"cargo clippy\"",
                        "toolSummary": "\"Lint workspace\""
                    }
                }]
            }),
            json!({"step_index": 2, "type": "GENERIC", "status": "DONE", "content": "ok"}),
        ],
    );
    let compact_src = home.source(compact_id);
    assert!(compact_src.path.ends_with("transcript.jsonl"));
    let compact_tx = home.load(compact_id);
    let Body::Tool(tool) = &compact_tx.items[1].body else {
        panic!("expected tool call");
    };
    assert_eq!(tool.title, "Lint workspace");
    assert_eq!(tool.subtitle.as_deref(), Some("cargo clippy"));

    // Case 2: only `conversations/<id>.db` (no JSONL files at all).
    let db_only = "dddddddd-dddd-dddd-dddd-dddddddddddd";
    let con = home.create_conversation_db(db_only);
    let user_payload = pb_msg(&[pb_bytes(19, &pb_msg(&[pb_bytes(2, b"Check DB fallback")]))]);
    let planner_payload = pb_planner_payload(
        "Running command.",
        "Need to inspect.",
        2,
        &[("c1", "run_command", json!({"CommandLine": "git status"}))],
    );
    let generic_payload = pb_msg(&[pb_bytes(
        140,
        &pb_msg(&[pb_bytes(2, &pb_msg(&[pb_bytes(1, b"permission denied")]))]),
    )]);
    let usage = pb_usage(1532, 100, 40, 0, 200, 10, "r-db");
    con.execute(
        "INSERT INTO steps (idx, step_type, status, metadata, step_payload) VALUES (0, 14, 3, ?, \
         ?)",
        (pb_step_meta(1_770_000_000, "", &[]), user_payload),
    )
    .unwrap();
    con.execute(
        "INSERT INTO steps (idx, step_type, status, metadata, step_payload) VALUES (1, 15, 3, ?, \
         ?)",
        (
            pb_step_meta(1_770_000_005, "Gemini 4 Neon (High)", &usage),
            planner_payload,
        ),
    )
    .unwrap();
    // Status 7 is ERROR in Antigravity's DB enum.
    con.execute(
        "INSERT INTO steps (idx, step_type, status, metadata, step_payload) VALUES (2, 132, 7, ?, \
         ?)",
        (pb_step_meta(1_770_000_006, "", &[]), generic_payload),
    )
    .unwrap();
    drop(con);

    let db_src = home.source(db_only);
    assert_eq!(db_src.path.extension().and_then(|e| e.to_str()), Some("db"));
    let tx = home.load(db_only);
    assert_eq!(tx.head.models, vec!["gemini-4-neon-high"]);
    assert_eq!(tx.head.usage, tx.spending.total());
    let tool_item = tx
        .items
        .iter()
        .find(|i| matches!(&i.body, Body::Tool(_)))
        .unwrap();
    let Body::Tool(call) = &tool_item.body else {
        unreachable!();
    };
    assert_eq!(call.status, ToolStatus::Error);
    let blocks = home.adapter.detail(&db_src, tool_item).unwrap();
    assert!(blocks.iter().any(|b| matches!(
        b,
        Block::Output { role: Role::Error, text } if text == "permission denied"
    )));
}

#[test]
fn refuses_images_outside_the_session_brain_directory() {
    let home = Home::new();
    let id = "eeeeeeee-eeee-eeee-eeee-eeeeeeeeeeee";
    drop(home.create_conversation_db(id));
    home.write(
        "secret.png",
        Blob::decode("image/png", PIXEL_PNG).unwrap().bytes,
    );
    home.write_jsonl(
        id,
        "transcript_full.jsonl",
        &[json!({
            "step_index": 0,
            "type": "USER_INPUT",
            "content": "hi",
            "media": [
                {"uri": format!("file:///x/brain/{id}/../../secret.png"), "mime_type": "image/png"},
                {"uri": "file:///x/other/secret.png", "mime_type": "image/png"}
            ]
        })],
    );
    let src = home.source(id);
    let tx = home.load(id);
    let Body::Prompt(p) = &tx.items[0].body else {
        panic!("expected prompt");
    };
    assert_eq!(p.images.len(), 2);
    assert_eq!(p.images[0].size, None);
    assert_eq!(p.images[1].size, None);
    assert!(home.adapter.blob(&src, &p.images[0]).is_err());
    assert!(home.adapter.blob(&src, &p.images[1]).is_err());
}

#[test]
fn live_detection_uses_daemon_pid_and_wal_snapshot_and_fails_closed() {
    let home = Home::new();
    let root = "10000000-0000-0000-0000-000000000001";
    let child = "10000000-0000-0000-0000-000000000002";
    let idle = "10000000-0000-0000-0000-000000000003";

    // Dead daemon -> no live sessions even if summary says RUNNING.
    home.write("daemon/dead.json", json!({"pid": u32::MAX - 3}).to_string());
    let db_path = home.dir.path().join("conversation_summaries.db");
    let writer = Connection::open(&db_path).unwrap();
    writer.pragma_update(None, "journal_mode", "WAL").unwrap();
    writer.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    writer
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
    writer
        .pragma_update(None, "wal_checkpoint", "TRUNCATE")
        .unwrap();
    // Hold a reader open so the subsequent inserts stay in `-wal` only.
    let reader = Connection::open(&db_path).unwrap();
    let _tx = reader.unchecked_transaction().unwrap();
    writer
        .execute(
            "INSERT INTO conversation_summaries VALUES (?1, 'Root', 'CASCADE_RUN_STATUS_IDLE', 0, \
             '', '')",
            [root],
        )
        .unwrap();
    writer
        .execute(
            "INSERT INTO conversation_summaries VALUES (?1, 'Child', \
             'CASCADE_RUN_STATUS_RUNNING', 1, ?2, 'worker')",
            [child, root],
        )
        .unwrap();
    writer
        .execute(
            "INSERT INTO conversation_summaries VALUES (?1, 'Idle', 'CASCADE_RUN_STATUS_IDLE', 0, \
             '', '')",
            [idle],
        )
        .unwrap();

    assert!(home.adapter.live().unwrap().is_empty());

    // Alive daemon -> snapshot reads WAL frames and propagates child -> root.
    home.write(
        "daemon/alive.json",
        json!({"pid": std::process::id()}).to_string(),
    );
    let live = home.adapter.live().unwrap();
    assert!(live.contains(child));
    assert!(live.contains(root));
    assert!(!live.contains(idle));

    // Corrupt daemon marker -> fails closed.
    home.write("daemon/broken.json", "{invalid");
    assert!(home.adapter.live().is_err());

    // Clean up locks before temp dir drops.
    drop(_tx);
    drop(reader);
    drop(writer);
}

#[test]
fn footprint_is_exact_and_re_discovers_identically_in_empty_home() {
    let home = Home::new();
    let root = "one";
    let child = "one-child";
    let other = "one2";

    drop(home.create_conversation_db(root));
    drop(home.create_conversation_db(child));
    drop(home.create_conversation_db(other));
    home.write("conversations/one.db-wal", b"wal");
    home.write("conversations/one.meta", b"meta");
    home.write("annotations/one.pbtxt", "title:\"Main\"\n");
    home.write("annotations/one2.pbtxt", "title:\"Other\"\n");
    home.write(
        "brain/one/.system_generated/subagents/one-child.json",
        json!({"conversationId": child, "subagentDescriptor": {"role": "Helper"}}).to_string(),
    );
    home.write(
        "brain/one2/.system_generated/logs/transcript_full.jsonl",
        "",
    );
    home.write("daemon/a.json", "{}");
    create_summaries_db(
        &home,
        &[(root, "Summary", "CASCADE_RUN_STATUS_IDLE", 0, "", "")],
    );

    let sources = home.adapter.discover().unwrap();
    let owned: Vec<&Source> = sources.iter().filter(|s| s.session == root).collect();
    assert_eq!(owned.len(), 2);

    let fp: HashSet<PathBuf> = home
        .adapter
        .footprint(&owned)
        .unwrap()
        .into_iter()
        .collect();
    let expected: HashSet<PathBuf> = [
        "conversations/one.db",
        "conversations/one.db-wal",
        "conversations/one.meta",
        "brain/one",
        "annotations/one.pbtxt",
        "conversations/one-child.db",
    ]
    .into_iter()
    .map(PathBuf::from)
    .collect();
    assert_eq!(fp, expected);

    // Reject unsafe ids in footprint.
    let mut bad = owned[0].clone();
    bad.id = "../escape".into();
    assert!(home.adapter.footprint(&[&bad]).is_err());

    // Copying only the footprint into an empty home (no conversation_summaries.db)
    // must rediscover the exact same session + subagent link.
    let unpacked = tempfile::tempdir().unwrap();
    for rel in &fp {
        let src = home.dir.path().join(rel);
        let dst = unpacked.path().join(rel);
        if src.is_dir() {
            copy_dir(&src, &dst);
        } else {
            fs::create_dir_all(dst.parent().unwrap()).unwrap();
            fs::copy(&src, &dst).unwrap();
        }
    }
    let unpacked_adapter = Antigravity::new(unpacked.path().to_owned());
    let rediscovered = unpacked_adapter.discover().unwrap();
    assert_eq!(rediscovered.len(), 2);
    assert!(rediscovered.iter().all(|s| s.session == root));
    assert!(
        rediscovered
            .iter()
            .any(|s| s.id == child && s.parent.as_deref() == Some(root))
    );
    assert!(matches!(unpacked_adapter.traces().unwrap(), Traces::None));
    assert!(matches!(home.adapter.traces().unwrap(), Traces::OutOfReach));
}

#[test]
fn resume_command_only_applies_to_cli_home() {
    let cli = Antigravity::new(PathBuf::from("/tmp/antigravity-cli"));
    assert_eq!(
        cli.resume_command("abc").as_deref(),
        Some("agy --conversation abc")
    );
    let acp = Antigravity::new(PathBuf::from("/tmp/antigravity-acp"));
    assert_eq!(acp.resume_command("abc"), None);
}

#[test]
fn live_propagates_through_owned_subagents_and_fails_closed_on_bad_summaries() {
    let home = Home::new();
    let root = "20000000-0000-0000-0000-000000000001";
    let child = "20000000-0000-0000-0000-000000000002";
    drop(home.create_conversation_db(root));
    drop(home.create_conversation_db(child));
    // Subagent link exists ONLY in `subagents/*.json`, not in summaries DB.
    home.write(
        &format!("brain/{root}/.system_generated/subagents/{child}.json"),
        json!({"conversationId": child, "subagentDescriptor": {"role": "Worker"}}).to_string(),
    );
    home.write(
        "daemon/alive.json",
        json!({"pid": std::process::id()}).to_string(),
    );

    // Missing conversation_summaries.db while daemon is alive fails closed.
    assert!(home.adapter.live().is_err());

    // Valid summaries with empty parent_conversation_id still marks root live.
    create_summaries_db(
        &home,
        &[
            (root, "Root", "CASCADE_RUN_STATUS_IDLE", 0, "", ""),
            (child, "Child", "CASCADE_RUN_STATUS_RUNNING", 0, "", ""),
        ],
    );
    let live = home.adapter.live().unwrap();
    assert!(live.contains(child));
    assert!(live.contains(root));

    // Missing `status` / `not_fully_idle` columns fails closed.
    let bad_cols = Home::new();
    bad_cols.write(
        "daemon/alive.json",
        json!({"pid": std::process::id()}).to_string(),
    );
    let con = Connection::open(bad_cols.dir.path().join("conversation_summaries.db")).unwrap();
    con.execute_batch("CREATE TABLE conversation_summaries (conversation_id TEXT PRIMARY KEY);")
        .unwrap();
    drop(con);
    assert!(bad_cols.adapter.live().is_err());

    // Unexpected column type in `not_fully_idle` fails closed.
    let bad_type = Home::new();
    bad_type.write(
        "daemon/alive.json",
        json!({"pid": std::process::id()}).to_string(),
    );
    let con = Connection::open(bad_type.dir.path().join("conversation_summaries.db")).unwrap();
    con.execute_batch(
        "CREATE TABLE conversation_summaries (
             conversation_id TEXT PRIMARY KEY,
             status TEXT,
             not_fully_idle TEXT
         );
         INSERT INTO conversation_summaries VALUES ('s1', 'CASCADE_RUN_STATUS_IDLE', 'not-an-int');",
    )
    .unwrap();
    drop(con);
    assert!(bad_type.adapter.live().is_err());

    // Malformed swarm roster while a session is active fails closed.
    let bad_swarm = Home::new();
    drop(bad_swarm.create_conversation_db(root));
    drop(bad_swarm.create_conversation_db(child));
    bad_swarm.write(
        "daemon/alive.json",
        json!({"pid": std::process::id()}).to_string(),
    );
    create_summaries_db(
        &bad_swarm,
        &[
            (root, "Root", "CASCADE_RUN_STATUS_IDLE", 0, "", ""),
            (child, "Child", "CASCADE_RUN_STATUS_RUNNING", 1, "", ""),
        ],
    );
    bad_swarm.write(
        &format!("brain/{root}/.system_generated/swarm/members.json"),
        "{\"members\":",
    );
    assert!(bad_swarm.adapter.live().is_err());

    // Malformed subagent descriptor while a session is active fails closed.
    let bad_sub = Home::new();
    drop(bad_sub.create_conversation_db(root));
    drop(bad_sub.create_conversation_db(child));
    bad_sub.write(
        "daemon/alive.json",
        json!({"pid": std::process::id()}).to_string(),
    );
    create_summaries_db(
        &bad_sub,
        &[(child, "Child", "CASCADE_RUN_STATUS_RUNNING", 1, "", "")],
    );
    bad_sub.write(
        &format!("brain/{root}/.system_generated/subagents/{child}.json"),
        "{\"conversationId\":",
    );
    assert!(bad_sub.adapter.live().is_err());

    // Unreadable `subagents` entry (file instead of directory) fails closed.
    let bad_sub_dir = Home::new();
    drop(bad_sub_dir.create_conversation_db(root));
    drop(bad_sub_dir.create_conversation_db(child));
    bad_sub_dir.write(
        "daemon/alive.json",
        json!({"pid": std::process::id()}).to_string(),
    );
    create_summaries_db(
        &bad_sub_dir,
        &[(child, "Child", "CASCADE_RUN_STATUS_RUNNING", 1, "", "")],
    );
    bad_sub_dir.write(
        &format!("brain/{root}/.system_generated/subagents"),
        "not-a-dir",
    );
    assert!(bad_sub_dir.adapter.live().is_err());

    // Corrupt conversation database while a session is active fails closed.
    let bad_db = Home::new();
    bad_db.write(&format!("conversations/{root}.db"), b"not a sqlite file");
    drop(bad_db.create_conversation_db(child));
    bad_db.write(
        "daemon/alive.json",
        json!({"pid": std::process::id()}).to_string(),
    );
    create_summaries_db(
        &bad_db,
        &[(child, "Child", "CASCADE_RUN_STATUS_RUNNING", 1, "", "")],
    );
    assert!(bad_db.adapter.live().is_err());
}

#[test]
fn reads_uncheckpointed_wal_rows_and_updates_stamp() {
    let home = Home::new();
    let jsonl_id = "30000000-0000-0000-0000-000000000001";
    let db_only_id = "30000000-0000-0000-0000-000000000002";

    // Case 1: JSONL thread whose `cwd` is still only in `-wal`.
    let w1 = home.create_conversation_db(jsonl_id);
    w1.pragma_update(None, "journal_mode", "WAL").unwrap();
    w1.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    w1.pragma_update(None, "wal_checkpoint", "TRUNCATE")
        .unwrap();
    home.write_jsonl(
        jsonl_id,
        "transcript_full.jsonl",
        &[json!({"step_index": 0, "type": "USER_INPUT", "content": "Hello"})],
    );
    let before = home.source(jsonl_id);
    assert_eq!(home.load(jsonl_id).head.cwd, None);

    let r1 = Connection::open(home.db_path(jsonl_id)).unwrap();
    let _tx1 = r1.unchecked_transaction().unwrap();
    w1.execute(
        "INSERT INTO trajectory_metadata_blob (idx, data) VALUES (0, ?)",
        [pb_trajectory_meta(
            "file:///F:/demo/wal-project",
            1_770_000_000,
        )],
    )
    .unwrap();
    assert!(
        fs::metadata(
            home.dir
                .path()
                .join(format!("conversations/{jsonl_id}.db-wal"))
        )
        .unwrap()
        .len()
            > 0
    );
    let after = home.source(jsonl_id);
    assert_ne!(
        (before.bytes, before.modified),
        (after.bytes, after.modified)
    );
    assert_eq!(
        home.adapter.stamp(&after).unwrap(),
        (after.bytes, after.modified)
    );
    assert_eq!(
        home.load(jsonl_id).head.cwd.as_deref(),
        Some("F:\\demo\\wal-project")
    );
    drop(_tx1);
    drop(r1);
    drop(w1);

    // Case 2: `.db`-only thread whose steps live only in `-wal`.
    let w2 = home.create_conversation_db(db_only_id);
    w2.pragma_update(None, "journal_mode", "WAL").unwrap();
    w2.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    w2.pragma_update(None, "wal_checkpoint", "TRUNCATE")
        .unwrap();
    let r2 = Connection::open(home.db_path(db_only_id)).unwrap();
    let _tx2 = r2.unchecked_transaction().unwrap();
    let user_payload = pb_msg(&[pb_bytes(19, &pb_msg(&[pb_bytes(2, b"WAL prompt")]))]);
    w2.execute(
        "INSERT INTO steps (idx, step_type, status, metadata, step_payload) VALUES (0, 14, 3, ?, \
         ?)",
        (pb_step_meta(1_770_000_000, "", &[]), user_payload),
    )
    .unwrap();
    let tx = home.load(db_only_id);
    assert_eq!(tx.items.len(), 1);
    assert!(matches!(&tx.items[0].body, Body::Prompt(p) if p.text == "WAL prompt"));
    drop(_tx2);
    drop(r2);
    drop(w2);
}

#[test]
fn tokens_avoid_double_counting_gen_metadata_and_keep_interleaved_checkpoints() {
    let home = Home::new();
    let id = "40000000-0000-0000-0000-000000000001";
    let con = home.create_conversation_db(id);
    let usage1 = pb_usage(1532, 1000, 200, 0, 500, 50, "gen-only-resp");
    con.execute(
        "INSERT INTO gen_metadata (idx, data) VALUES (0, ?)",
        [pb_gen_metadata(
            id,
            id,
            "CORTEX_TRAJECTORY_SOURCE_CLI",
            "Gemini 4 Neon (High)",
            &usage1,
        )],
    )
    .unwrap();
    // Step 1 is in `steps`, with NULL metadata (usage lives only in
    // `gen_metadata`).
    con.execute(
        "INSERT INTO steps (idx, step_type, status, metadata, step_payload) VALUES (1, 15, 3, \
         NULL, NULL)",
        [],
    )
    .unwrap();
    drop(con);

    home.write_jsonl(
        id,
        "transcript_full.jsonl",
        &[
            json!({"step_index": 0, "type": "USER_INPUT", "content": "Run two tools"}),
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "model": "gemini-4-neon-high",
                "input_tokens": 1000,
                "cache_read_tokens": 500,
                "output_tokens": 200,
                "tool_calls": [
                    {"name": "run_command", "args": {"CommandLine": "echo 1"}},
                    {"name": "run_command", "args": {"CommandLine": "echo 2"}}
                ]
            }),
            json!({"step_index": 2, "type": "GENERIC", "status": "DONE", "content": "1"}),
            // Interleaved CHECKPOINT (uncheckpointed in DB, 700 fallback tokens)
            // and background SYSTEM_MESSAGE between parallel tool results.
            json!({
                "step_index": 3,
                "type": "CHECKPOINT",
                "input_tokens": 700,
                "output_tokens": 50,
                "content": "Summary"
            }),
            json!({
                "step_index": 4,
                "type": "SYSTEM_MESSAGE",
                "content": concat!(
                    "<SYSTEM_MESSAGE>\n[Message] sender=s1/task-2 ",
                    "content=Task id \"s1/task-2\" finished with result:\nok\n</SYSTEM_MESSAGE>"
                )
            }),
            json!({"step_index": 5, "type": "GENERIC", "status": "DONE", "content": "2"}),
        ],
    );

    let tx = home.load(id);
    // 1000 from gen_metadata (NOT 2000!) + 700 from interleaved CHECKPOINT = 1700.
    assert_eq!(tx.head.usage, tx.spending.total());
    assert_eq!(tx.head.usage.input, 1700);
    assert_eq!(tx.head.usage.output, 250);
    assert_eq!(tx.head.usage.cache_read, 500);

    // Both parallel tool calls paired cleanly despite interleaved checkpoint &
    // system notice.
    let tool_statuses: Vec<ToolStatus> = tx
        .items
        .iter()
        .filter_map(|i| match &i.body {
            Body::Tool(call) => Some(call.status),
            _ => None,
        })
        .collect();
    assert_eq!(tool_statuses, vec![ToolStatus::Ok, ToolStatus::Ok]);
    assert!(
        tx.items
            .iter()
            .any(|i| matches!(&i.body, Body::Notice(n) if n.kind == NoticeKind::Compaction))
    );
    assert!(
        tx.items
            .iter()
            .any(|i| matches!(&i.body, Body::Notice(n) if n.kind == NoticeKind::Background))
    );

    // Same interleaved background SYSTEM_MESSAGE in a `.db`-only thread.
    let db_only = "40000000-0000-0000-0000-000000000002";
    let con = home.create_conversation_db(db_only);
    let planner = pb_planner_payload(
        "",
        "",
        0,
        &[
            ("c1", "run_command", json!({"CommandLine": "echo a"})),
            ("c2", "run_command", json!({"CommandLine": "echo b"})),
        ],
    );
    let out_a = pb_msg(&[pb_bytes(
        140,
        &pb_msg(&[pb_bytes(2, &pb_msg(&[pb_bytes(1, b"a")]))]),
    )]);
    let sys_bg = pb_msg(&[pb_bytes(
        1,
        b"<SYSTEM_MESSAGE>\n[Message] sender=s1/task-3 content=Task id \"s1/task-3\" finished:\nok\n</SYSTEM_MESSAGE>",
    )]);
    let out_b = pb_msg(&[pb_bytes(
        140,
        &pb_msg(&[pb_bytes(2, &pb_msg(&[pb_bytes(1, b"b")]))]),
    )]);
    con.execute(
        "INSERT INTO steps (idx, step_type, status, metadata, step_payload) VALUES (0, 15, 3, ?, \
         ?)",
        (
            pb_step_meta(1_770_000_000, "Gemini 4 Neon (High)", &[]),
            planner,
        ),
    )
    .unwrap();
    con.execute(
        "INSERT INTO steps (idx, step_type, status, metadata, step_payload) VALUES (1, 132, 3, ?, \
         ?)",
        (pb_step_meta(1_770_000_001, "", &[]), out_a),
    )
    .unwrap();
    con.execute(
        "INSERT INTO steps (idx, step_type, status, metadata, step_payload) VALUES (2, 101, 3, ?, \
         ?)",
        (pb_step_meta(1_770_000_002, "", &[]), sys_bg),
    )
    .unwrap();
    con.execute(
        "INSERT INTO steps (idx, step_type, status, metadata, step_payload) VALUES (3, 132, 3, ?, \
         ?)",
        (pb_step_meta(1_770_000_003, "", &[]), out_b),
    )
    .unwrap();
    drop(con);

    let db_tx = home.load(db_only);
    let db_statuses: Vec<ToolStatus> = db_tx
        .items
        .iter()
        .filter_map(|i| match &i.body {
            Body::Tool(call) => Some(call.status),
            _ => None,
        })
        .collect();
    assert_eq!(db_statuses, vec![ToolStatus::Ok, ToolStatus::Ok]);
    assert!(
        db_tx
            .items
            .iter()
            .any(|i| matches!(&i.body, Body::Notice(n) if n.kind == NoticeKind::Background))
    );
}

fn copy_dir(src: &std::path::Path, dst: &std::path::Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let target = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}
