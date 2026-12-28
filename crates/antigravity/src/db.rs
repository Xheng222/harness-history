//! Read-only SQLite access and protobuf extraction for Antigravity databases.
//!
//! Normal reads open databases with `immutable=1` so SQLite never creates a
//! `-shm` file inside the harness home. When `live()` needs uncommitted WAL
//! rows from `conversation_summaries.db`, it copies the small database and its
//! WAL into a temporary directory first.

use std::collections::HashMap;
use std::collections::HashSet;
use std::fs;
use std::path::Path;

use hh_core::Millis;
use hh_core::Request;
use hh_core::Result;
use hh_core::Usage;
use rusqlite::Connection;
use rusqlite::OpenFlags;
use tempfile::TempDir;

use crate::proto;

/// Maximum combined size of `conversation_summaries.db` and its WAL to copy
/// into a temporary snapshot when checking live sessions.
const MAX_SUMMARY_SNAPSHOT: u64 = 32 << 20;

/// Maximum combined size of a `conversations/<id>.db` and its WAL to copy into
/// a temporary snapshot when reading uncheckpointed WAL rows.
const MAX_CONVERSATION_SNAPSHOT: u64 = 64 << 20;

/// Cap individual protobuf payloads read from a conversation database.
const MAX_PAYLOAD_BYTES: i64 = 4 << 20;

// Step types in `conversations/<id>.db` (`steps.step_type`).
pub const STEP_USER_INPUT: i64 = 14;
pub const STEP_PLANNER_RESPONSE: i64 = 15;
pub const STEP_ERROR_MESSAGE: i64 = 17;
pub const STEP_CHECKPOINT: i64 = 23;
pub const STEP_SYSTEM_MESSAGE: i64 = 101;
pub const STEP_INVOKE_SUBAGENT: i64 = 127;
pub const STEP_GENERIC: i64 = 132;

/// Open a SQLite file strictly read-only without creating shared-memory files.
pub fn open_immutable(path: &Path) -> Option<Connection> {
    if !path.is_file() {
        return None;
    }
    let escaped = path
        .to_str()?
        .replace('\\', "/")
        .replace('%', "%25")
        .replace('?', "%3F")
        .replace('#', "%23");
    Connection::open_with_flags(
        format!("file:{escaped}?immutable=1"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )
    .ok()
}

/// Open a SQLite database without touching the original directory, including
/// uncommitted WAL frames by copying `.db` and `-wal` into a temporary folder
/// when `-wal` is non-empty. Verifies both files are unchanged around the copy
/// so a concurrent checkpoint cannot produce a torn snapshot.
pub fn open_snapshot(path: &Path, max_bytes: u64) -> Result<Option<(Option<TempDir>, Connection)>> {
    let wal = sibling(path, "-wal");
    for _ in 0..3 {
        let db_meta = match fs::metadata(path) {
            Ok(meta) if meta.is_file() => meta,
            Ok(_) => anyhow::bail!("{} is not a file", path.display()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        let wal_meta = match fs::metadata(&wal) {
            Ok(meta) => Some(meta),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => return Err(err.into()),
        };
        let wal_len = wal_meta.as_ref().map_or(0, fs::Metadata::len);
        if wal_len == 0 {
            let db = open_immutable(path)
                .ok_or_else(|| anyhow::anyhow!("cannot open {}", path.display()))?;
            return Ok(Some((None, db)));
        }
        anyhow::ensure!(
            db_meta.len().saturating_add(wal_len) <= max_bytes,
            "{} is too large to snapshot",
            path.display()
        );
        let before_db = (db_meta.len(), db_meta.modified().ok());
        let before_wal = (wal_len, wal_meta.as_ref().and_then(|m| m.modified().ok()));

        let temp = tempfile::tempdir()?;
        let name = path
            .file_name()
            .ok_or_else(|| anyhow::anyhow!("missing database name"))?;
        let copy_db = temp.path().join(name);
        fs::copy(path, &copy_db)?;
        let copy_wal = sibling(&copy_db, "-wal");
        match fs::copy(&wal, &copy_wal) {
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err.into()),
        }

        let after_db = fs::metadata(path)
            .ok()
            .map(|m| (m.len(), m.modified().ok()));
        let after_wal = fs::metadata(&wal)
            .ok()
            .map(|m| (m.len(), m.modified().ok()));
        if after_db == Some(before_db) && after_wal == Some(before_wal) {
            let db = Connection::open_with_flags(&copy_db, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
            return Ok(Some((Some(temp), db)));
        }
    }
    anyhow::bail!("{} changed while snapshotting", path.display())
}

/// Open a `conversations/<id>.db`, replaying any non-empty WAL in a temporary
/// directory without writing to the harness home.
pub fn open_conversation(db_path: &Path) -> Result<Option<(Option<TempDir>, Connection)>> {
    open_snapshot(db_path, MAX_CONVERSATION_SNAPSHOT)
}

fn sibling(path: &Path, suffix: &str) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    name.into()
}

/// Row from `conversation_summaries.db`.
#[derive(Debug, Default)]
pub struct SummaryRow {
    pub title: Option<String>,
    pub status: String,
    pub not_fully_idle: bool,
    pub parent_id: Option<String>,
    pub agent_name: Option<String>,
}

/// Read `conversation_summaries.db`. When `snapshot` is true (live check), WAL
/// frames are included via a temporary copy, and a missing database, missing
/// status columns, or undecodable values are errors.
pub fn read_summaries(home: &Path, snapshot: bool) -> Result<HashMap<String, SummaryRow>> {
    let path = home.join("conversation_summaries.db");
    let (_temp, db) = if snapshot {
        let Some(opened) = open_snapshot(&path, MAX_SUMMARY_SNAPSHOT)? else {
            anyhow::bail!(
                "missing {} while an Antigravity daemon is running",
                path.display()
            );
        };
        opened
    } else {
        let Some(db) = open_immutable(&path) else {
            return Ok(HashMap::new());
        };
        (None, db)
    };
    let columns = table_columns(&db, "conversation_summaries")?;
    if !columns.contains("conversation_id") {
        anyhow::ensure!(
            !snapshot,
            "{} is missing conversation_summaries.conversation_id",
            path.display()
        );
        return Ok(HashMap::new());
    }
    if snapshot {
        anyhow::ensure!(
            columns.contains("status") && columns.contains("not_fully_idle"),
            "{} is missing status columns in conversation_summaries",
            path.display()
        );
    }
    let col = |name: &str, fallback: &str| {
        if columns.contains(name) {
            name.to_owned()
        } else {
            fallback.to_owned()
        }
    };
    let sql = format!(
        "SELECT conversation_id, {}, {}, {}, {}, {} FROM conversation_summaries",
        col("title", "''"),
        col("status", "''"),
        col("not_fully_idle", "0"),
        col("parent_conversation_id", "''"),
        col("agent_name", "''"),
    );
    let mut stmt = db.prepare(&sql)?;
    let mut rows = stmt.query([])?;
    let mut out = HashMap::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let title: String = row
            .get::<_, Option<String>>(1)
            .ok()
            .flatten()
            .unwrap_or_default();
        let (status, not_fully_idle, parent) = if snapshot {
            (
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<String>>(4)?.unwrap_or_default(),
            )
        } else {
            (
                row.get::<_, Option<String>>(2)
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                row.get::<_, Option<i64>>(3)
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                row.get::<_, Option<String>>(4)
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
            )
        };
        let agent: String = row
            .get::<_, Option<String>>(5)
            .ok()
            .flatten()
            .unwrap_or_default();
        out.insert(
            id,
            SummaryRow {
                title: non_empty(title),
                status,
                not_fully_idle: not_fully_idle != 0,
                parent_id: non_empty(parent),
                agent_name: non_empty(agent),
            },
        );
    }
    Ok(out)
}

fn table_columns(db: &Connection, table: &str) -> Result<HashSet<String>> {
    let mut stmt = db.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = stmt.query([])?;
    let mut cols = HashSet::new();
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        cols.insert(name);
    }
    Ok(cols)
}

/// Child conversation launched by a `STEP_INVOKE_SUBAGENT` step.
#[derive(Debug, Clone)]
pub struct InvokeChild {
    pub conversation_id: String,
    pub role: Option<String>,
    pub prompt: Option<String>,
}

/// Session-owned metadata read from `conversations/<id>.db`.
#[derive(Debug, Default)]
pub struct ConversationMeta {
    pub cwd: Option<String>,
    pub started_at: Option<Millis>,
    pub root_cascade_id: Option<String>,
    pub client: Option<String>,
    pub invoke_children: Vec<InvokeChild>,
}

/// Read lightweight metadata from `conversations/<id>.db` for discovery,
/// replaying any non-empty WAL via a temporary copy and falling back to an
/// immutable read if the WAL cannot be snapshotted.
pub fn read_meta(db_path: &Path) -> ConversationMeta {
    match open_conversation(db_path) {
        Ok(Some((_temp, db))) => read_meta_from(&db),
        Ok(None) => ConversationMeta::default(),
        Err(_) => open_immutable(db_path)
            .map(|db| read_meta_from(&db))
            .unwrap_or_default(),
    }
}

/// Strict variant of `read_meta` used by `live()` when resolving subagent
/// links: fails closed on any snapshot, I/O, or SQLite error.
pub fn read_meta_strict(db_path: &Path) -> Result<ConversationMeta> {
    let Some((_temp, db)) = open_conversation(db_path)? else {
        return Ok(ConversationMeta::default());
    };
    read_meta_from_strict(&db)
}

fn read_meta_from(db: &Connection) -> ConversationMeta {
    let mut meta = ConversationMeta::default();
    let _ = fill_meta(db, &mut meta, false);
    meta
}

fn read_meta_from_strict(db: &Connection) -> Result<ConversationMeta> {
    let mut meta = ConversationMeta::default();
    fill_meta(db, &mut meta, true)?;
    Ok(meta)
}

fn fill_meta(db: &Connection, meta: &mut ConversationMeta, strict: bool) -> Result<()> {
    let tables = if strict {
        table_names_strict(db)?
    } else {
        table_names(db)
    };
    if tables.contains("trajectory_metadata_blob") {
        let res: Result<()> = (|| {
            let mut stmt = db.prepare(
                "SELECT data FROM trajectory_metadata_blob WHERE length(data) <= ? LIMIT 2",
            )?;
            let mut rows = stmt.query([MAX_PAYLOAD_BYTES])?;
            while let Some(row) = rows.next()? {
                if let Ok(blob) = row.get::<_, Vec<u8>>(0) {
                    parse_trajectory_blob(&blob, meta);
                }
            }
            Ok(())
        })();
        if strict {
            res?;
        }
    }
    if tables.contains("gen_metadata") {
        let res: Result<()> = (|| {
            let mut stmt = db.prepare(
                "SELECT data FROM gen_metadata WHERE length(data) <= ? ORDER BY idx LIMIT 1",
            )?;
            if let Some(blob) = stmt
                .query_row([MAX_PAYLOAD_BYTES], |row| row.get::<_, Vec<u8>>(0))
                .optional()?
            {
                parse_gen_header(&blob, meta);
            }
            Ok(())
        })();
        if strict {
            res?;
        }
    }
    if tables.contains("steps") {
        let res: Result<()> = (|| {
            let mut stmt = db.prepare(
                "SELECT step_payload FROM steps WHERE step_type = ? AND step_format = 0 AND \
                 length(step_payload) <= ? ORDER BY idx",
            )?;
            let mut rows = stmt.query([STEP_INVOKE_SUBAGENT, MAX_PAYLOAD_BYTES])?;
            while let Some(row) = rows.next()? {
                if let Ok(blob) = row.get::<_, Vec<u8>>(0) {
                    parse_invoke_step(&blob, &mut meta.invoke_children);
                }
            }
            Ok(())
        })();
        if strict {
            res?;
        }
    }
    Ok(())
}

fn parse_trajectory_blob(blob: &[u8], meta: &mut ConversationMeta) {
    let Some(fields) = proto::parse(blob) else {
        return;
    };
    if meta.started_at.is_none()
        && let Some(ts) = proto::bytes(&fields, 2)
    {
        meta.started_at = proto::timestamp_ms(ts);
    }
    if meta.cwd.is_none() {
        for ws in proto::all_bytes(&fields, 1) {
            if let Some(ws_fields) = proto::parse(ws)
                && let Some(uri) = proto::text(&ws_fields, 1)
                && let Some(path) = file_uri_to_path(uri)
            {
                meta.cwd = Some(path);
                break;
            }
        }
    }
    if meta.cwd.is_none() {
        for raw_uri in proto::all_bytes(&fields, 7) {
            if let Ok(uri) = std::str::from_utf8(raw_uri)
                && let Some(path) = file_uri_to_path(uri)
            {
                meta.cwd = Some(path);
                break;
            }
        }
    }
}

fn parse_gen_header(blob: &[u8], meta: &mut ConversationMeta) {
    let Some(root) = proto::parse(blob) else {
        return;
    };
    let Some(inner) = proto::bytes(&root, 1).and_then(proto::parse) else {
        return;
    };
    let mut cascade_id = None;
    let mut root_id = None;
    for entry in proto::all_bytes(&inner, 20) {
        let Some(kv) = proto::parse(entry) else {
            continue;
        };
        let (Some(k), Some(v)) = (proto::text(&kv, 1), proto::text(&kv, 2)) else {
            continue;
        };
        match k {
            "cascade_id" if !v.is_empty() => cascade_id = Some(v.to_owned()),
            "root_cascade_id" if !v.is_empty() => root_id = Some(v.to_owned()),
            "trajectory_source" if meta.client.is_none() => {
                meta.client = parse_client_source(v);
            }
            _ => {}
        }
    }
    if let Some(root_id) = root_id
        && cascade_id.as_deref() != Some(root_id.as_str())
    {
        meta.root_cascade_id = Some(root_id);
    }
}

fn parse_client_source(source: &str) -> Option<String> {
    let tail = source
        .strip_prefix("CORTEX_TRAJECTORY_SOURCE_")
        .unwrap_or(source)
        .trim();
    if tail.is_empty() || tail.eq_ignore_ascii_case("UNSPECIFIED") {
        return None;
    }
    Some(tail.to_ascii_lowercase().replace('_', "-"))
}

fn parse_invoke_step(blob: &[u8], out: &mut Vec<InvokeChild>) {
    let Some(fields) = proto::parse(blob) else {
        return;
    };
    let Some(invoke) = proto::bytes(&fields, 143).and_then(proto::parse) else {
        return;
    };
    let specs: Vec<(Option<String>, Option<String>)> = proto::all_bytes(&invoke, 9)
        .map(|spec| {
            let Some(sf) = proto::parse(spec) else {
                return (None, None);
            };
            let role = proto::text(&sf, 2)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let prompt = proto::text(&sf, 3)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            (role, prompt)
        })
        .collect();
    for (idx, result) in proto::all_bytes(&invoke, 10).enumerate() {
        let Some(rf) = proto::parse(result) else {
            continue;
        };
        let Some(cid) = proto::text(&rf, 1).map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let (role, prompt) = specs.get(idx).cloned().unwrap_or((None, None));
        out.push(InvokeChild {
            conversation_id: cid.to_owned(),
            role,
            prompt,
        });
    }
}

/// Usage, model, and timing details read from `conversations/<id>.db`.
#[derive(Debug, Default)]
pub struct DbEnrichment {
    pub meta: ConversationMeta,
    /// Deduplicated per-request usage across `gen_metadata` and
    /// `steps.metadata`.
    pub requests: Vec<Request>,
    /// All step indexes present in the SQLite `steps` table.
    pub db_steps: HashSet<u64>,
    /// Thinking duration in milliseconds per `PLANNER_RESPONSE` step index.
    pub thinking_ms: HashMap<u64, u64>,
}

/// Read metadata, token spending, and thinking durations from an opened
/// `conversations/<id>.db` connection.
pub fn read_enrichment_from(db: &Connection) -> DbEnrichment {
    let meta = read_meta_from(db);
    let tables = table_names(db);
    let mut learned_models: HashMap<u64, Option<String>> = HashMap::new();
    let mut gens = Vec::new();
    let mut steps_meta = Vec::new();
    let mut db_steps = HashSet::new();
    let mut thinking_ms = HashMap::new();

    if tables.contains("gen_metadata")
        && let Ok(mut stmt) =
            db.prepare("SELECT idx, data FROM gen_metadata WHERE length(data) <= ? ORDER BY idx")
        && let Ok(mut rows) = stmt.query([MAX_PAYLOAD_BYTES])
    {
        while let Ok(Some(row)) = rows.next() {
            let (Ok(idx), Ok(blob)) = (row.get::<_, i64>(0), row.get::<_, Vec<u8>>(1)) else {
                continue;
            };
            if let Some(entry) = parse_usage_meta(&blob, false) {
                if entry.model_id > 0 && is_concrete_model(&entry.model) {
                    remember_model(&mut learned_models, entry.model_id, &entry.model);
                }
                gens.push((idx as u64, entry));
            }
        }
    }

    if tables.contains("steps")
        && let Ok(mut stmt) = db.prepare(
            "SELECT idx, step_type, metadata, CASE WHEN step_type = ? AND step_format = 0 AND \
             length(step_payload) <= ? THEN step_payload END FROM steps ORDER BY idx",
        )
        && let Ok(mut rows) = stmt.query([STEP_PLANNER_RESPONSE, MAX_PAYLOAD_BYTES])
    {
        while let Ok(Some(row)) = rows.next() {
            let Ok(idx) = row.get::<_, i64>(0) else {
                continue;
            };
            let idx = idx as u64;
            db_steps.insert(idx);
            if let Ok(Some(meta_blob)) = row.get::<_, Option<Vec<u8>>>(2)
                && meta_blob.len() as i64 <= MAX_PAYLOAD_BYTES
                && let Some(entry) = parse_usage_meta(&meta_blob, true)
            {
                if entry.model_id > 0 && is_concrete_model(&entry.model) {
                    remember_model(&mut learned_models, entry.model_id, &entry.model);
                }
                steps_meta.push((idx, entry));
            }
            if let Ok(Some(payload)) = row.get::<_, Option<Vec<u8>>>(3)
                && let Some(ms) = planner_thinking_ms(&payload)
            {
                thinking_ms.insert(idx, ms);
            }
        }
    }

    let mut candidates = Vec::new();

    for (source, list) in [("step", &steps_meta), ("gen", &gens)] {
        for (idx, entry) in list {
            for (u_idx, raw_usage) in entry.usages.iter().enumerate() {
                let model_id = if raw_usage.model_id > 0 {
                    raw_usage.model_id
                } else {
                    entry.model_id
                };
                let matches = |m: &RawMeta| model_id == 0 || m.model_id == model_id;
                let mut model = if matches(entry) && !entry.model.is_empty() {
                    entry.model.clone()
                } else {
                    String::new()
                };
                let mut from_fallback = false;
                if model.is_empty() && model_id > 0 {
                    if let Some(Some(known)) = learned_models.get(&model_id) {
                        model = known.clone();
                    } else if let Some(fallback) = model_id_fallback(model_id) {
                        model = fallback.to_owned();
                        from_fallback = true;
                    }
                }
                if raw_usage.usage == Usage::default() {
                    continue;
                }
                let quality = if !from_fallback && is_concrete_model(&model) {
                    2
                } else if !model.is_empty() {
                    1
                } else {
                    0
                };
                let keys = if raw_usage.keys.is_empty() {
                    vec![format!("{source}:{idx}:{u_idx}")]
                } else {
                    raw_usage.keys.clone()
                };
                candidates.push(Candidate {
                    keys,
                    model: rate_model(&model),
                    quality,
                    usage: raw_usage.usage,
                });
            }
        }
    }

    let requests = dedupe_candidates(candidates);
    DbEnrichment {
        meta,
        requests,
        db_steps,
        thinking_ms,
    }
}

fn planner_thinking_ms(payload: &[u8]) -> Option<u64> {
    let fields = proto::parse(payload)?;
    let planner = proto::bytes(&fields, 20).and_then(proto::parse)?;
    let dur = proto::bytes(&planner, 11)?;
    proto::duration_ms(dur)
}

struct RawUsage {
    model_id: u64,
    usage: Usage,
    keys: Vec<String>,
}

struct RawMeta {
    model: String,
    model_id: u64,
    usages: Vec<RawUsage>,
}

fn parse_usage_meta(blob: &[u8], is_step: bool) -> Option<RawMeta> {
    let root = proto::parse(blob)?;
    let data = if is_step {
        root
    } else {
        proto::bytes(&root, 1).and_then(proto::parse)?
    };
    let model_msg = if is_step {
        proto::bytes(&data, 24).and_then(proto::parse)
    } else {
        None
    };
    let primary_bytes = proto::bytes(&data, if is_step { 9 } else { 4 });
    let primary = primary_bytes.and_then(parse_usage_blob);
    let mut usages = Vec::new();
    let primary_model_id = primary.as_ref().map_or(0, |u| u.model_id);
    if let Some(u) = primary {
        usages.push(u);
    }
    for retry in proto::all_bytes(&data, if is_step { 28 } else { 17 }) {
        if let Some(rf) = proto::parse(retry)
            && let Some(ru) = proto::bytes(&rf, 2).and_then(parse_usage_blob)
        {
            usages.push(ru);
        }
    }
    // For step metadata, model names and ids live only inside field 24;
    // top-level fields 1, 8 and 12 are timestamps and a step UUID.
    let model_fields = if is_step {
        model_msg.as_deref()
    } else {
        Some(data.as_slice())
    };
    let names: Vec<String> = match model_fields {
        Some(fields) => {
            let name_fields = if is_step { [12u32, 8] } else { [19, 21] };
            name_fields
                .into_iter()
                .filter_map(|f| proto::text(fields, f))
                .map(normalize_model_name)
                .collect()
        }
        None => Vec::new(),
    };
    let model = names
        .iter()
        .find(|n| is_concrete_model(n))
        .or_else(|| {
            names
                .iter()
                .find(|n| !n.is_empty() && !n.starts_with("model_") && !n.starts_with("model-"))
        })
        .cloned()
        .unwrap_or_default();
    let model_id = model_fields
        .and_then(|fields| proto::varint(fields, if is_step { 1 } else { 3 }))
        .filter(|&id| id > 0)
        .unwrap_or(primary_model_id);
    Some(RawMeta {
        model,
        model_id,
        usages,
    })
}

fn parse_usage_blob(blob: &[u8]) -> Option<RawUsage> {
    let fields = proto::parse(blob)?;
    let model_id = proto::varint(&fields, 1).unwrap_or_default();
    let input = proto::varint(&fields, 2).unwrap_or_default();
    let raw_out = proto::varint(&fields, 3).unwrap_or_default();
    let cache_write = proto::varint(&fields, 4).unwrap_or_default();
    let cache_read = proto::varint(&fields, 5).unwrap_or_default();
    let reasoning_raw = proto::varint(&fields, 9).unwrap_or_default();
    let text_out = proto::varint(&fields, 10).unwrap_or_default();
    let output = raw_out.max(reasoning_raw.saturating_add(text_out));
    let reasoning = output.min(reasoning_raw);
    let mut keys = Vec::new();
    for key_field in [11u32, 12, 7] {
        if let Some(id) = proto::text(&fields, key_field)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            keys.push(format!("{key_field}:{id}"));
        }
    }
    Some(RawUsage {
        model_id,
        usage: Usage {
            input,
            cache_read,
            cache_write,
            output,
            reasoning,
        },
        keys,
    })
}

struct Candidate {
    keys: Vec<String>,
    model: String,
    quality: u8,
    usage: Usage,
}

/// Deduplicate candidates sharing any response key (from `steps.metadata` and
/// `gen_metadata`), preferring concrete models and richer token counts.
fn dedupe_candidates(candidates: Vec<Candidate>) -> Vec<Request> {
    let mut key_owner: HashMap<String, usize> = HashMap::new();
    let mut kept: Vec<Option<Candidate>> = Vec::new();
    for candidate in candidates {
        let mut merged_into: Option<usize> = None;
        for key in &candidate.keys {
            if let Some(&owner) = key_owner.get(key) {
                merged_into = Some(owner);
                break;
            }
        }
        match merged_into {
            Some(owner) => {
                if let Some(existing) = kept[owner].as_mut() {
                    if candidate.quality > existing.quality
                        || (candidate.quality == existing.quality
                            && candidate.usage.total() > existing.usage.total())
                    {
                        existing.model = candidate.model;
                        existing.quality = candidate.quality;
                    }
                    if candidate.usage.total() > existing.usage.total()
                        || candidate.usage.reasoning > existing.usage.reasoning
                        || candidate.usage.cache_write > existing.usage.cache_write
                    {
                        existing.usage = candidate.usage;
                    }
                }
                for key in candidate.keys {
                    key_owner.entry(key).or_insert(owner);
                }
            }
            None => {
                let slot = kept.len();
                for key in &candidate.keys {
                    key_owner.insert(key.clone(), slot);
                }
                kept.push(Some(candidate));
            }
        }
    }
    kept.into_iter()
        .flatten()
        .map(|c| Request {
            model: c.model,
            fast: false,
            usage: c.usage,
            hour_write: 0,
        })
        .collect()
}

fn remember_model(map: &mut HashMap<u64, Option<String>>, id: u64, model: &str) {
    match map.get_mut(&id) {
        None => {
            map.insert(id, Some(model.to_owned()));
        }
        Some(prev) => {
            if let Some(existing) = prev
                && rate_model(existing) != rate_model(model)
            {
                *prev = None;
            }
        }
    }
}

/// Normalize display model strings such as `"Gemini 4 Neon (XHigh)"` or
/// `"Claude 4.5 Sonnet"` into hyphenated identifiers.
pub fn normalize_model_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    let base = if let Some(open) = lower.rfind('(')
        && lower.ends_with(')')
    {
        let prefix = lower[..open].trim_end();
        let inner = lower[open + 1..lower.len() - 1].trim();
        format!("{prefix}-{inner}")
    } else {
        lower
    };
    let dashed: String = base.split_whitespace().collect::<Vec<_>>().join("-");
    if let Some(rest) = dashed.strip_prefix("claude-") {
        let mut parts = rest.split('-');
        if let (Some(ver), Some(family)) = (parts.next(), parts.next())
            && ver.bytes().next().is_some_and(|b| b.is_ascii_digit())
            && matches!(family, "sonnet" | "opus" | "haiku")
        {
            let tail: Vec<&str> = parts.collect();
            let ver = ver.replace('.', "-");
            let mut out = format!("claude-{family}-{ver}");
            for part in tail {
                out.push('-');
                out.push_str(&part.replace('.', "-"));
            }
            return out;
        }
        return dashed.replace('.', "-");
    }
    dashed
}

fn is_concrete_model(model: &str) -> bool {
    let valid_prefix = (model.starts_with("gemini-")
        && model.as_bytes().get(7).is_some_and(u8::is_ascii_digit))
        || model.starts_with("claude-sonnet-")
        || model.starts_with("claude-opus-")
        || model.starts_with("claude-haiku-")
        || model.starts_with("gpt-");
    valid_prefix
        && !matches!(
            model,
            "gemini-3-flash-a"
                | "gemini-3-flash-b"
                | "gemini-3-flash-agent"
                | "gemini-3-flash-agent-a"
                | "gemini-3-flash-agent-b"
        )
}

/// Map effort and routing variants to the base model name used for pricing.
pub fn rate_model(model: &str) -> String {
    let model = normalize_model_name(model);
    if model.is_empty() {
        return String::new();
    }
    let mut base = model.as_str();
    loop {
        match base {
            "gemini-3-flash-a"
            | "gemini-3-flash-b"
            | "gemini-3-flash-agent"
            | "gemini-3-flash-agent-a"
            | "gemini-3-flash-agent-b" => return "gemini-3.5-flash".into(),
            "gemini-3.7-flash-safety-le" => return "gemini-3.7-flash".into(),
            "gemini-pro-orchestrator-neon" => return "gemini-4-neon".into(),
            "gemini-pro-orchestrator-argon" | "gemini-pro-orchestrator-g1-pro" => {
                return "gemini-4-argon".into();
            }
            "gemini-pro-orchestrator" => return "gemini-4-carbon".into(),
            _ => {}
        }
        if base.starts_with("gemini-") && (base.ends_with("-b") || base.ends_with("-h")) {
            base = &base[..base.len() - 2];
            continue;
        }
        let mut stripped_any = false;
        for suffix in [
            "-extra-low",
            "-xhigh",
            "-low",
            "-medium",
            "-high",
            "-tiered",
            "-control",
            "-thinking",
            "-agent",
            "-orchestrator",
            "-trial",
            "-n",
            "-r",
            "-s",
        ] {
            if let Some(stripped) = base.strip_suffix(suffix) {
                base = stripped;
                stripped_any = true;
                break;
            }
        }
        if !stripped_any {
            break;
        }
    }
    match base {
        "gemini-3-flash" => "gemini-3-flash-preview".into(),
        "gemini-3.1-pro" => "gemini-3.1-pro-preview".into(),
        "gemini-neon" => "gemini-4-neon".into(),
        "gemini-carbon" => "gemini-4-carbon".into(),
        "gemini-hydrogen" => "gemini-4-hydrogen".into(),
        _ => base.to_owned(),
    }
}

fn model_id_fallback(id: u64) -> Option<&'static str> {
    Some(match id {
        246 => "gemini-2.5-pro",
        312 => "gemini-2.5-flash",
        313 | 329 => "gemini-2.5-flash-thinking",
        330 => "gemini-2.5-flash-lite",
        281 | 282 => "claude-sonnet-4",
        290 | 291 => "claude-opus-4",
        333 | 334 => "claude-sonnet-4-5",
        340 | 341 => "claude-haiku-4-5",
        342 => "gpt-oss-120b-medium",
        1016 | 1036 | 1037 => "gemini-3.1-pro",
        1018 | 1047 | 1084 => "gemini-3-flash-preview",
        1020 => "gemini-3.5-flash-medium",
        1021 => "gemini-3.1-flash-image",
        1026 => "claude-opus-4-6",
        1035 => "claude-sonnet-4-6",
        1050 => "gemini-3.1-flash-lite",
        1071..=1073 | 1196 | 1266 => "gemini-3.6-flash",
        1132 | 1133 | 1187 => "gemini-3.5-flash",
        1298..=1301 => "gemini-3.7-flash",
        1318..=1322 => "gemini-3.8-flash",
        1402 => "claude-opus-5-5",
        1417..=1419 => "gemini-4-argon",
        1427 | 1437 => "gemini-4-carbon",
        1525..=1527 => "gemini-4-hydrogen",
        1532 | 1533 | 1535 => "gemini-4-neon",
        1537 => "gemini-pro-orchestrator-neon",
        1667 => "gemini-pro-orchestrator",
        1669 => "gemini-4-hydrogen-orchestrator",
        1681 => "gemini-pro-orchestrator-argon",
        _ => return None,
    })
}

/// Decoded step from `conversations/<id>.db` when no JSONL transcript exists.
#[derive(Debug, Clone)]
pub struct DbStep {
    pub idx: u64,
    pub step_type: i64,
    pub status: i64,
    pub at: Option<Millis>,
    pub thinking: Option<String>,
    pub thinking_ms: Option<u64>,
    pub content: Option<String>,
    pub error: Option<String>,
    pub model: Option<String>,
    pub tool_calls: Vec<DbToolCall>,
}

#[derive(Debug, Clone)]
pub struct DbToolCall {
    pub name: String,
    pub args: serde_json::Value,
}

/// Read all steps directly from an opened `conversations/<id>.db` connection
/// (fallback when no `transcript_full.jsonl` or `transcript.jsonl` exists).
pub fn read_db_steps_from(db: &Connection) -> Result<Vec<DbStep>> {
    let tables = table_names(db);
    if !tables.contains("steps") {
        return Ok(Vec::new());
    }
    let mut stmt = db.prepare(
        "SELECT idx, step_type, status, metadata, CASE WHEN step_format = 0 AND \
         length(step_payload) <= ? THEN step_payload END FROM steps ORDER BY idx",
    )?;
    let mut rows = stmt.query([MAX_PAYLOAD_BYTES])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let idx = row.get::<_, i64>(0)? as u64;
        let step_type: i64 = row.get(1)?;
        let status: i64 = row.get(2)?;
        let meta: Option<Vec<u8>> = row.get(3).ok().flatten();
        let payload: Option<Vec<u8>> = row.get(4).ok().flatten();
        out.push(decode_db_step(
            idx,
            step_type,
            status,
            meta.as_deref(),
            payload.as_deref(),
        ));
    }
    Ok(out)
}

/// Read one step by index from an opened `conversations/<id>.db` connection.
pub fn read_db_step_from(db: &Connection, idx: u64) -> Result<Option<DbStep>> {
    let mut stmt = db.prepare(
        "SELECT step_type, status, metadata, CASE WHEN step_format = 0 AND length(step_payload) \
         <= ? THEN step_payload END FROM steps WHERE idx = ?",
    )?;
    let row = stmt
        .query_row([MAX_PAYLOAD_BYTES, idx as i64], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Option<Vec<u8>>>(2).ok().flatten(),
                row.get::<_, Option<Vec<u8>>>(3).ok().flatten(),
            ))
        })
        .optional()?;
    Ok(row.map(|(step_type, status, meta, payload)| {
        decode_db_step(idx, step_type, status, meta.as_deref(), payload.as_deref())
    }))
}

fn decode_db_step(
    idx: u64,
    step_type: i64,
    status: i64,
    meta: Option<&[u8]>,
    payload: Option<&[u8]>,
) -> DbStep {
    let meta_fields = meta.and_then(proto::parse);
    let at = meta_fields
        .as_deref()
        .and_then(|f| proto::bytes(f, 1))
        .and_then(proto::timestamp_ms);
    let model = meta
        .and_then(|blob| parse_usage_meta(blob, true))
        .and_then(|raw| {
            if !raw.model.is_empty() {
                Some(raw.model)
            } else if raw.model_id > 0 {
                model_id_fallback(raw.model_id).map(str::to_owned)
            } else {
                None
            }
        });
    let mut step = DbStep {
        idx,
        step_type,
        status,
        at,
        thinking: None,
        thinking_ms: None,
        content: None,
        error: None,
        model,
        tool_calls: Vec::new(),
    };
    let Some(fields) = payload.and_then(proto::parse) else {
        return step;
    };
    match step_type {
        STEP_USER_INPUT => {
            if let Some(ui) = proto::bytes(&fields, 19).and_then(proto::parse) {
                let text = proto::text(&ui, 2).map(str::to_owned).or_else(|| {
                    let joined: Vec<String> = proto::all_bytes(&ui, 3)
                        .filter_map(|p| {
                            proto::parse(p).and_then(|pf| proto::text(&pf, 1).map(str::to_owned))
                        })
                        .collect();
                    (!joined.is_empty()).then(|| joined.join("\n"))
                });
                step.content = text;
            }
        }
        STEP_PLANNER_RESPONSE => {
            if let Some(pr) = proto::bytes(&fields, 20).and_then(proto::parse) {
                step.content = proto::text(&pr, 1).map(str::to_owned);
                step.thinking = proto::text(&pr, 3).map(str::to_owned);
                step.thinking_ms = proto::bytes(&pr, 11).and_then(proto::duration_ms);
                for tc_bytes in proto::all_bytes(&pr, 7) {
                    let Some(tc) = proto::parse(tc_bytes) else {
                        continue;
                    };
                    let Some(name) = proto::text(&tc, 2) else {
                        continue;
                    };
                    let args = proto::text(&tc, 3)
                        .and_then(|s| serde_json::from_str(s).ok())
                        .unwrap_or_else(|| serde_json::Value::Object(Default::default()));
                    step.tool_calls.push(DbToolCall {
                        name: name.to_owned(),
                        args,
                    });
                }
            }
        }
        STEP_GENERIC => {
            if let Some(generic) = proto::bytes(&fields, 140).and_then(proto::parse)
                && let Some(out) = proto::bytes(&generic, 2).and_then(proto::parse)
            {
                step.content = proto::text(&out, 1).map(str::to_owned);
            }
        }
        STEP_ERROR_MESSAGE => {
            step.error = first_readable_text(&fields);
        }
        STEP_CHECKPOINT | STEP_SYSTEM_MESSAGE => {
            step.content = first_readable_text(&fields);
        }
        _ => {}
    }
    step
}

fn first_readable_text(fields: &[proto::Field<'_>]) -> Option<String> {
    for field in fields {
        if field.number == 5 {
            continue;
        }
        if let proto::Wire::Bytes(bytes) = field.value {
            if let Some(nested) = proto::parse(bytes)
                && let Some(text) = nested.iter().find_map(|nf| match nf.value {
                    proto::Wire::Bytes(raw) => std::str::from_utf8(raw)
                        .ok()
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_owned),
                    _ => None,
                })
            {
                return Some(text);
            }
            if let Ok(text) = std::str::from_utf8(bytes)
                && !text.trim().is_empty()
            {
                return Some(text.to_owned());
            }
        }
    }
    None
}

fn table_names(db: &Connection) -> HashSet<String> {
    table_names_strict(db).unwrap_or_default()
}

fn table_names_strict(db: &Connection) -> Result<HashSet<String>> {
    let mut stmt = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table'")?;
    let mut rows = stmt.query([])?;
    let mut names = HashSet::new();
    while let Some(row) = rows.next()? {
        names.insert(row.get::<_, String>(0)?);
    }
    Ok(names)
}

/// Convert a `file://` URI (Windows or POSIX) into a filesystem path string.
pub fn file_uri_to_path(uri: &str) -> Option<String> {
    let trimmed = uri.trim();
    let rest = trimmed.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let decoded = percent_decode(rest);
    // Windows drive URI: `file:///F:/work/repo` -> `F:\work\repo`
    let bytes = decoded.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        return Some(decoded[1..].replace('/', "\\"));
    }
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Some(decoded.replace('/', "\\"));
    }
    (!decoded.is_empty()).then_some(decoded)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = bytes.get(i + 1..i + 3)
            && let Ok(hex) = std::str::from_utf8(hex)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn non_empty(value: String) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

trait OptionalRow<T> {
    fn optional(self) -> std::result::Result<Option<T>, rusqlite::Error>;
}

impl<T> OptionalRow<T> for std::result::Result<T, rusqlite::Error> {
    fn optional(self) -> std::result::Result<Option<T>, rusqlite::Error> {
        match self {
            Ok(v) => Ok(Some(v)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_file_uris_on_windows_and_posix() {
        assert_eq!(
            file_uri_to_path("file:///F:/work/my%20repo").as_deref(),
            Some("F:\\work\\my repo")
        );
        assert_eq!(
            file_uri_to_path("file:///home/dev/atlas").as_deref(),
            Some("/home/dev/atlas")
        );
        assert_eq!(file_uri_to_path("https://example.com"), None);
    }

    #[test]
    fn normalizes_models_and_rate_models() {
        assert_eq!(
            normalize_model_name("Gemini 4 Neon (XHigh)"),
            "gemini-4-neon-xhigh"
        );
        assert_eq!(
            normalize_model_name("Claude 4.5 Sonnet"),
            "claude-sonnet-4-5"
        );
        assert_eq!(rate_model("gemini-4-neon-xhigh"), "gemini-4-neon");
        assert_eq!(rate_model("gemini-4-neon-xhigh-r"), "gemini-4-neon");
        assert_eq!(rate_model("gemini-4-neon-r"), "gemini-4-neon");
        assert_eq!(rate_model("gemini-3-flash-agent"), "gemini-3.5-flash");
        assert_eq!(rate_model("gemini-3-flash-agent-high"), "gemini-3.5-flash");
        assert_eq!(rate_model("gemini-3-flash-b-high"), "gemini-3.5-flash");
        assert_eq!(rate_model("gemini-pro-orchestrator"), "gemini-4-carbon");
        assert_eq!(
            rate_model("gemini-pro-orchestrator-high"),
            "gemini-4-carbon"
        );
        assert_eq!(rate_model("gemini-pro-orchestrator-neon"), "gemini-4-neon");
        assert_eq!(
            rate_model("gemini-pro-orchestrator-neon-xhigh"),
            "gemini-4-neon"
        );
        assert_eq!(rate_model("gemini-3-flash"), "gemini-3-flash-preview");
        assert_eq!(rate_model("gemini-3.1-pro"), "gemini-3.1-pro-preview");
    }

    #[test]
    fn step_metadata_without_model_message_ignores_top_level_uuid_field() {
        let mut usage = Vec::new();
        proto::encode_u64(1, 1535, &mut usage);
        proto::encode_u64(2, 100, &mut usage);
        proto::encode_bytes(11, b"resp-step-only", &mut usage);

        let mut ts = Vec::new();
        proto::encode_u64(1, 1_700_000_000, &mut ts);

        let mut step_meta = Vec::new();
        proto::encode_bytes(8, &ts, &mut step_meta);
        proto::encode_bytes(9, &usage, &mut step_meta);
        proto::encode_bytes(12, b"11111111-1111-4111-8111-111111111111", &mut step_meta);

        let parsed = parse_usage_meta(&step_meta, true).unwrap();
        assert_eq!(parsed.model, "");
        assert_eq!(parsed.model_id, 1535);
        assert_eq!(parsed.usages.len(), 1);
        assert_eq!(parsed.usages[0].model_id, 1535);

        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE gen_metadata (idx INTEGER, data BLOB);
             CREATE TABLE steps (idx INTEGER, step_type INTEGER, step_format INTEGER, metadata \
             BLOB, step_payload BLOB);",
        )
        .unwrap();
        db.execute(
            "INSERT INTO steps (idx, step_type, step_format, metadata, step_payload) VALUES (0, \
             ?, 0, ?, NULL)",
            rusqlite::params![STEP_PLANNER_RESPONSE, step_meta],
        )
        .unwrap();

        let enrichment = read_enrichment_from(&db);
        assert_eq!(enrichment.requests.len(), 1);
        assert_eq!(enrichment.requests[0].model, "gemini-4-neon");
        assert_eq!(enrichment.requests[0].usage.input, 100);
    }

    #[test]
    fn explicit_gen_model_beats_id_fallback_when_id_is_ambiguous() {
        let encode_gen = |model_id: u64, model_name: &str, key: &[u8], input: u64| {
            let mut usage = Vec::new();
            proto::encode_u64(1, model_id, &mut usage);
            proto::encode_u64(2, input, &mut usage);
            proto::encode_bytes(11, key, &mut usage);
            let mut inner = Vec::new();
            proto::encode_u64(3, model_id, &mut inner);
            proto::encode_bytes(4, &usage, &mut inner);
            proto::encode_bytes(19, model_name.as_bytes(), &mut inner);
            let mut root = Vec::new();
            proto::encode_bytes(1, &inner, &mut root);
            root
        };
        let encode_step_without_model = |model_id: u64, key: &[u8], input: u64| {
            let mut usage = Vec::new();
            proto::encode_u64(1, model_id, &mut usage);
            proto::encode_u64(2, input, &mut usage);
            proto::encode_bytes(11, key, &mut usage);
            let mut meta = Vec::new();
            proto::encode_bytes(9, &usage, &mut meta);
            meta
        };

        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE gen_metadata (idx INTEGER, data BLOB);
             CREATE TABLE steps (idx INTEGER, step_type INTEGER, step_format INTEGER, metadata \
             BLOB, step_payload BLOB);",
        )
        .unwrap();

        // Both generations share id 1020 with different explicit model names,
        // so `learned_models` stays ambiguous and steps fall back to the static
        // table. Explicit `gen_metadata` names must still win over the fallback.
        db.execute(
            "INSERT INTO gen_metadata (idx, data) VALUES (0, ?), (1, ?)",
            rusqlite::params![
                encode_gen(1020, "gemini-3.6-flash", b"resp-a", 200),
                encode_gen(1020, "gemini-3.5-flash", b"resp-b", 300),
            ],
        )
        .unwrap();
        db.execute(
            "INSERT INTO steps (idx, step_type, step_format, metadata, step_payload) VALUES (0, \
             ?, 0, ?, NULL), (1, ?, 0, ?, NULL)",
            rusqlite::params![
                STEP_PLANNER_RESPONSE,
                encode_step_without_model(1020, b"resp-a", 200),
                STEP_PLANNER_RESPONSE,
                encode_step_without_model(1020, b"resp-b", 300),
            ],
        )
        .unwrap();

        let enrichment = read_enrichment_from(&db);
        let models: Vec<(&str, u64)> = enrichment
            .requests
            .iter()
            .map(|r| (r.model.as_str(), r.usage.input))
            .collect();
        assert_eq!(
            models,
            vec![("gemini-3.6-flash", 200), ("gemini-3.5-flash", 300)]
        );
    }
}
