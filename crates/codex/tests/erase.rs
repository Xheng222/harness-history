//! The executable doubles as a tiny app-server. Only the test child gets
//! the private PATH, so this can run alongside other tests.

use std::env;
use std::fs::{self};
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

use hh_codex::Codex;
use hh_core::Adapter;
use hh_core::Traces;
use rusqlite::Connection;
use serde_json::Value;
use serde_json::json;
use tempfile::tempdir;

const MAIN: &str = "12345678-aaaa-bbbb-cccc-123456789001";
const CHILD: &str = "12345678-aaaa-bbbb-cccc-123456789002";
const OTHER: &str = "12345678-aaaa-bbbb-cccc-123456789003";

fn main() {
    match env::args().nth(1).as_deref() {
        Some("app-server") => serve(),
        Some("check") => check(),
        _ => {
            let dir = tempdir().unwrap();
            let exe = env::current_exe().unwrap();
            let name = format!("codex{}", env::consts::EXE_SUFFIX);
            fs::copy(&exe, dir.path().join(name)).unwrap();
            let child = Command::new(exe)
                .arg("check")
                .env("PATH", dir.path())
                .env_remove("CODEX_SQLITE_HOME")
                .status()
                .unwrap();
            assert!(child.success());
        }
    }
}

fn serve() {
    let home = PathBuf::from(env::var_os("CODEX_HOME").unwrap());
    let databases = PathBuf::from(env::var_os("CODEX_SQLITE_HOME").unwrap());
    assert_ne!(databases, home);
    assert!(databases.join("state_5.sqlite").exists());
    assert_eq!(env::args().len(), 2);
    let config = fs::read_to_string(home.join("config.toml")).unwrap();
    for key in ["sqlite_home", "log_dir"] {
        assert!(config.contains(&format!("{key} = {}", json!(databases))));
    }
    assert!(env::var_os("OPENAI_API_KEY").is_none());
    fs::File::create_new(home.join("started")).unwrap();
    let mut initialized = false;
    for line in io::stdin().lines() {
        let request: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let id = &request["id"];
        let reply = match request["method"].as_str().unwrap() {
            "initialize" if home.join("reject").exists() => {
                json!({"id":id,"error":{"code":-32600,"message":"unavailable"}})
            }
            "initialize" => json!({"id":id, "result":{"codexHome":home}}),
            "initialized" => {
                initialized = true;
                continue;
            }
            "thread/delete" => {
                assert!(initialized);
                let thread = request["params"]["threadId"].as_str().unwrap();
                fs::write(home.join(thread), []).unwrap();
                println!(r#"{{"method":"some/notification"}}"#);
                match thread {
                    CHILD => {
                        json!({"id":id,"error":{"code":-32600,"message":format!("thread not found: {thread}")}})
                    }
                    OTHER => json!({"id":id,"error":{"code":-32601,"message":"unknown method"}}),
                    _ if home.join("refuse").exists() => {
                        json!({"id":id,"error":{"code":-32600,"message":"in use"}})
                    }
                    _ if home.join("exit").exists() => return,
                    _ => json!({"id":id,"result":{}}),
                }
            }
            _ => panic!(),
        };
        println!("{reply}");
    }
    fs::write(home.join("stopped"), []).unwrap();
}

fn check() {
    let temp = tempdir().unwrap();
    let home = temp.path().join("home");
    let scratch = temp.path().join("scratch");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&scratch).unwrap();
    let adapter = Codex::new(home.clone());
    assert!(matches!(adapter.traces().unwrap(), Traces::None));
    let config = home.join("config.toml");
    fs::write(&config, "sqlite_home = 'outside'").unwrap();
    assert!(matches!(adapter.traces().unwrap(), Traces::OutOfReach));
    fs::remove_file(config).unwrap();
    let state = Connection::open(home.join("state_5.sqlite")).unwrap();
    state
        .execute_batch(
            "
        PRAGMA journal_mode=WAL;
        CREATE TABLE threads(id TEXT, attached_thread_parent_id TEXT);
        CREATE TABLE backfill_state(id INTEGER, status TEXT);
        INSERT INTO backfill_state VALUES (1, 'complete');
        CREATE TABLE thread_spawn_edges(parent_thread_id TEXT, child_thread_id TEXT);
    ",
        )
        .unwrap();
    let batch = || match adapter.traces().unwrap() {
        Traces::Erasable(eraser) => eraser,
        _ => panic!(),
    };
    let mut waiting = batch();
    state
        .execute("UPDATE backfill_state SET status='pending'", [])
        .unwrap();
    assert!(waiting.erase(&scratch, &[MAIN]).is_err());
    state
        .execute_batch(
            "
        UPDATE backfill_state SET status='complete';
        CREATE TABLE damaged(a INTEGER CHECK(a=1));
        PRAGMA ignore_check_constraints=ON;
        INSERT INTO damaged VALUES(0);
    ",
        )
        .unwrap();
    assert!(batch().erase(&scratch, &[MAIN]).is_err());
    assert!(!scratch.join("started").exists());
    state.execute("DROP TABLE damaged", []).unwrap();

    let mut eraser = batch();
    state
        .execute("INSERT INTO threads VALUES (?,?)", [OTHER, MAIN])
        .unwrap();
    assert!(
        eraser
            .erase(&scratch, &[MAIN])
            .unwrap_err()
            .to_string()
            .contains("attached")
    );
    state
        .execute("UPDATE threads SET attached_thread_parent_id=NULL", [])
        .unwrap();
    let segment = rollout(&scratch, MAIN, OTHER);
    assert!(
        eraser
            .erase(&scratch, &[MAIN])
            .unwrap_err()
            .to_string()
            .contains("rollout id")
    );
    fs::remove_file(segment).unwrap();
    state.execute("DELETE FROM threads", []).unwrap();
    state
        .execute("INSERT INTO thread_spawn_edges VALUES (?,?)", [MAIN, CHILD])
        .unwrap();
    assert!(eraser.erase(&scratch, &[MAIN]).is_err());
    assert!(!scratch.join(MAIN).exists());

    eraser.erase(&scratch, &[MAIN, CHILD]).unwrap();
    assert!(scratch.join(MAIN).exists());
    assert!(!scratch.join(CHILD).exists());
    state.execute("DELETE FROM thread_spawn_edges", []).unwrap();
    eraser.erase(&scratch, &[MAIN, CHILD]).unwrap();
    assert!(scratch.join(CHILD).exists());
    assert!(
        eraser
            .erase(&scratch, &[OTHER])
            .unwrap_err()
            .to_string()
            .contains("Codex is too old")
    );

    let returned = rollout(&home, OTHER, MAIN);
    assert!(eraser.erase(&scratch, &[MAIN]).is_err());
    fs::remove_file(returned).unwrap();
    fs::write(scratch.join("refuse"), []).unwrap();
    assert!(
        eraser
            .erase(&scratch, &[MAIN])
            .unwrap_err()
            .to_string()
            .contains("in use")
    );
    drop(eraser);
    assert!(scratch.join("stopped").exists());

    let rejected = temp.path().join("rejected");
    fs::create_dir(&rejected).unwrap();
    fs::write(rejected.join("reject"), []).unwrap();
    assert!(
        batch()
            .erase(&rejected, &[MAIN])
            .unwrap_err()
            .to_string()
            .contains("unavailable")
    );
    let scratch = temp.path().join("exit");
    fs::create_dir(&scratch).unwrap();
    fs::write(scratch.join("exit"), []).unwrap();
    let mut eraser = batch();
    assert!(eraser.erase(&scratch, &[MAIN]).is_err());
    assert!(eraser.erase(&scratch, &[MAIN]).is_err());
    fs::write(home.join("state_6.sqlite"), []).unwrap();
    assert!(adapter.traces().is_err());
}

fn rollout(home: &Path, thread: &str, segment: &str) -> PathBuf {
    let dir = home.join("archived_sessions");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!(
        "rollout-2026-04-12T00-00-00-{thread}_{segment}.jsonl.zst"
    ));
    fs::write(&path, []).unwrap();
    path
}
