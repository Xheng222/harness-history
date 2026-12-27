//! Cache of what was parsed: a summary per thread, and its text for search.
//!
//! Everything here can be deleted at any time and is rebuilt from the threads.

use std::collections::HashMap;
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;

use hh_core::Body;
use hh_core::Result;
use hh_core::Source;
use hh_core::Summary;
use hh_core::Transcript;
use serde::Deserialize;
use serde::Serialize;
use ts_rs::TS;
use xxhash_rust::xxh3::xxh3_64;
use zstd::bulk::Decompressor;
use zstd::zstd_safe::get_frame_content_size;

use crate::files::read_json;
use crate::files::write_atomic;
use crate::files::write_json;

/// Raised when the layout of the cache changes.
const VERSION: u32 = 3;
/// Zstandard level of the texts. Higher ones save little and take much longer.
const LEVEL: i32 = 3;

#[derive(Default, Serialize, Deserialize)]
struct Stored {
    version: u32,
    threads: HashMap<String, Entry>,
    #[serde(skip)]
    is_new: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    revision: u32,
    summary: Summary,
}

pub struct Index {
    file: PathBuf,
    texts: PathBuf,
    stored: Mutex<Stored>,
}

/// Names one state of a thread. The same thread can be on several shelves with
/// different content, and it moves between them without changing.
pub fn thread_key(harness: &str, source: &Source) -> String {
    let Source {
        id,
        bytes,
        modified,
        ..
    } = source;
    format!("{harness}:{id}:{bytes}:{modified}")
}

/// Which part of a conversation a text belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum Field {
    Prompt,
    Reply,
    /// Reasoning and tool calls.
    Work,
}

impl Index {
    pub fn open(folder: &Path) -> Self {
        let file = folder.join("index.json");
        let stored: Option<Stored> = read_json(&file);
        let mut stored = stored
            .filter(|stored| stored.version == VERSION)
            .unwrap_or_default();
        let texts = folder.join("text");
        let entries = fs::read_dir(&texts).into_iter().flatten().flatten();
        let mut found: HashSet<_> = entries.map(|entry| entry.path()).collect();
        // Either half is useless without the other.
        stored
            .threads
            .retain(|key, _| found.remove(&text_path(&texts, key)));
        for path in found {
            let _ = fs::remove_file(path);
        }
        Self {
            file,
            texts,
            stored: Mutex::new(stored),
        }
    }

    /// Summary of a thread, if it was indexed in this state.
    pub fn get(&self, key: &str, revision: u32) -> Option<Summary> {
        let stored = self.stored.lock().unwrap();
        let entry = stored.threads.get(key)?;
        (entry.revision == revision).then(|| entry.summary.clone())
    }

    pub fn put(
        &self,
        key: &str,
        revision: u32,
        summary: Summary,
        transcript: &Transcript,
    ) -> Result<()> {
        write_atomic(&text_path(&self.texts, key), &encode(transcript)?)?;
        let mut stored = self.stored.lock().unwrap();
        stored.is_new = true;
        let entry = Entry { revision, summary };
        stored.threads.insert(key.to_owned(), entry);
        Ok(())
    }

    /// Forget the threads that no longer exist, with their text, and write the
    /// summaries.
    pub fn save(&self, existing: &HashSet<String>) -> Result<()> {
        let mut stored = self.stored.lock().unwrap();
        let before = stored.threads.len();
        stored.threads.retain(|key, _| {
            let exists = existing.contains(key);
            if !exists {
                let _ = fs::remove_file(text_path(&self.texts, key));
            }
            exists
        });
        if stored.is_new || stored.threads.len() < before {
            stored.version = VERSION;
            write_json(&self.file, &*stored)?;
            stored.is_new = false;
        }
        Ok(())
    }

    pub fn text(&self, key: &str) -> Option<Text> {
        let text = fs::read(text_path(&self.texts, key)).ok();
        let text = text.and_then(|packed| Text::decode(&packed));
        if text.is_none() {
            // The next refresh reads the thread again.
            self.stored.lock().unwrap().threads.remove(key);
        }
        text
    }
}

fn text_path(texts: &Path, key: &str) -> PathBuf {
    texts.join(format!("{:016x}", xxh3_64(key.as_bytes())))
}

/// Searchable text of a thread: all pieces in one buffer, with a table that
/// maps positions back to items.
///
/// Layout, compressed as a whole, all numbers `u32` in little endian: the count
/// of the pieces, then `item`, `field` and `end` of each piece, then the text
/// in UTF-8. `end` counts from the start of the text.
pub struct Text {
    bytes: Vec<u8>,
    pieces: Vec<Piece>,
    start: usize,
}

#[derive(Clone, Copy)]
pub struct Piece {
    pub item: u32,
    pub field: Field,
    end: u32,
}

const PIECE: usize = 12;

fn encode(transcript: &Transcript) -> Result<Vec<u8>> {
    let mut table = Vec::new();
    let mut text = String::new();
    let mut count = 0u32;
    for (index, item) in transcript.items.iter().enumerate() {
        let field = match &item.body {
            Body::Prompt(prompt) => {
                text.push_str(&prompt.text);
                Field::Prompt
            }
            Body::Reply { text: reply } => {
                text.push_str(reply);
                Field::Reply
            }
            Body::Thinking { text: thought, .. } => {
                text.push_str(thought);
                Field::Work
            }
            Body::Tool(call) => {
                text.push_str(&call.title);
                text.push('\n');
                text.push_str(call.text.as_deref().unwrap_or_default());
                Field::Work
            }
            Body::Notice(_) => continue,
        };
        // Keeps a match from running across two pieces.
        text.push('\0');
        for value in [index as u32, field as u32, text.len() as u32] {
            table.extend_from_slice(&value.to_le_bytes());
        }
        count += 1;
    }
    let mut out = Vec::with_capacity(4 + table.len() + text.len());
    out.extend_from_slice(&count.to_le_bytes());
    out.append(&mut table);
    out.extend_from_slice(text.as_bytes());
    Ok(zstd::bulk::compress(&out, LEVEL)?)
}

fn unpack(packed: &[u8]) -> Option<Vec<u8>> {
    let size = get_frame_content_size(packed).ok()??;
    let mut bytes = Vec::new();
    // The size in a damaged file can be anything.
    bytes.try_reserve_exact(size.try_into().ok()?).ok()?;
    let mut decompressor = Decompressor::new().ok()?;
    decompressor.decompress_to_buffer(packed, &mut bytes).ok()?;
    Some(bytes)
}

impl Text {
    fn decode(packed: &[u8]) -> Option<Self> {
        let bytes = unpack(packed)?;
        let count = u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
        let start = count.checked_mul(PIECE)?.checked_add(4)?;
        let table = bytes.get(4..start)?;
        let number = |piece: &[u8], at: usize| {
            u32::from_le_bytes([piece[at], piece[at + 1], piece[at + 2], piece[at + 3]])
        };
        let pieces = table.chunks_exact(PIECE).map(|piece| Piece {
            item: number(piece, 0),
            field: match number(piece, 4) {
                0 => Field::Prompt,
                1 => Field::Reply,
                _ => Field::Work,
            },
            end: number(piece, 8),
        });
        let pieces: Vec<Piece> = pieces.collect();
        let is_ordered = pieces.is_sorted_by(|a, b| a.end < b.end)
            && pieces.first().is_none_or(|piece| piece.end > 0);
        let end = pieces.last().map_or(0, |piece| piece.end as usize);
        if !is_ordered || end != bytes.len() - start {
            return None;
        }
        Some(Self {
            bytes,
            pieces,
            start,
        })
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes[self.start..]
    }

    /// Index of the piece that contains a position.
    pub fn piece_at(&self, position: usize) -> usize {
        self.pieces
            .partition_point(|piece| piece.end as usize <= position)
    }

    pub fn piece(&self, index: usize) -> Piece {
        self.pieces[index]
    }

    /// Text of a piece and where it starts.
    pub fn slice(&self, index: usize) -> (usize, &str) {
        let start = index
            .checked_sub(1)
            .map_or(0, |before| self.pieces[before].end as usize);
        let end = self.pieces[index].end as usize - 1;
        (
            start,
            std::str::from_utf8(&self.bytes()[start..end]).unwrap_or_default(),
        )
    }
}

#[cfg(test)]
mod tests {
    use hh_core::Item;
    use hh_core::Prompt;

    use super::*;

    #[test]
    fn maps_positions_to_items() {
        let item = |body| Item {
            at: None,
            spans: Vec::new(),
            superseded: false,
            body,
        };
        let prompt = Prompt {
            text: "同步上游".into(),
            ..Prompt::default()
        };
        let transcript = Transcript {
            items: vec![
                item(Body::Prompt(prompt)),
                item(Body::Reply {
                    text: "done".into(),
                }),
            ],
            ..Transcript::default()
        };
        let text = Text::decode(&encode(&transcript).unwrap()).unwrap();
        let at = memchr_find(text.bytes(), b"done");
        let piece = text.piece_at(at);
        assert_eq!(
            (text.piece(piece).item, text.piece(piece).field),
            (1, Field::Reply)
        );
        assert_eq!(text.slice(piece), (at, "done"));
        assert_eq!(text.slice(0), (0, "同步上游"));
    }

    #[test]
    fn reads_a_thread_again_when_its_text_is_damaged() {
        let folder = tempfile::tempdir().unwrap();
        let index = Index::open(folder.path());
        let transcript = Transcript::default();
        let file = text_path(&index.texts, "a");
        let put = || {
            let summary = Summary::of(&transcript);
            index.put("a", 1, summary, &transcript).unwrap();
            assert!(index.text("a").is_some());
            fs::read(&file).unwrap()
        };
        let whole = put();
        // A frame that claims to hold more than fits into memory.
        let mut huge = vec![0x28, 0xb5, 0x2f, 0xfd, 0xe0];
        huge.extend([0xff; 7]);
        huge.extend([0x0f, 1, 0, 0]);
        // A whole frame, but the table in it lacks its only piece.
        let short = zstd::bulk::compress(&[1, 0, 0, 0], LEVEL).unwrap();
        for damaged in [&whole[..whole.len() - 3], b"plain", b"", &huge, &short] {
            put();
            fs::write(&file, damaged).unwrap();
            assert!(index.text("a").is_none());
            assert!(index.get("a", 1).is_none());
        }
    }

    fn memchr_find(bytes: &[u8], needle: &[u8]) -> usize {
        bytes
            .windows(needle.len())
            .position(|window| window == needle)
            .unwrap()
    }
}
