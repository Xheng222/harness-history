//! Parallel reading of append-only JSONL files.

use std::fs::File;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;
use std::path::Path;

use rayon::prelude::*;
use serde::de::DeserializeOwned;

use crate::Context;
use crate::Result;
use crate::model::Span;

/// Memory held while scanning, unless a single line is longer.
const CHUNK: usize = 32 << 20;

/// Run `parse` on every line, in parallel, and return the results in file
/// order.
///
/// The file is read in chunks, so memory stays bounded however large the thread
/// is. A last line without a line break is passed on as well; it is either
/// complete or fails to parse.
pub fn scan<T, F>(path: &Path, parse: F) -> Result<Vec<T>>
where
    T: Send,
    F: Fn(Span, &[u8]) -> Option<T> + Sync,
{
    let mut file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let size = file.metadata()?.len() as usize;
    let mut buffer: Vec<u8> = Vec::with_capacity(size.min(CHUNK) + 1);
    let mut base = 0u64;
    let mut out = Vec::new();
    loop {
        let wanted = CHUNK.saturating_sub(buffer.len()).max(CHUNK / 2);
        let read = file.by_ref().take(wanted as u64).read_to_end(&mut buffer)?;
        let end = if read == 0 {
            buffer.len()
        } else {
            match memchr::memrchr(b'\n', &buffer) {
                Some(last) => last + 1,
                None => continue,
            }
        };
        let lines = split(&buffer[..end], base);
        out.par_extend(
            lines
                .into_par_iter()
                .filter_map(|(span, line)| parse(span, line)),
        );
        if read == 0 {
            return Ok(out);
        }
        buffer.drain(..end);
        base += end as u64;
    }
}

/// Read back lines found by `scan`.
pub fn read_spans(path: &Path, spans: &[Span]) -> Result<Vec<Vec<u8>>> {
    let mut file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    spans
        .iter()
        .map(|span| {
            file.seek(SeekFrom::Start(span.offset))?;
            let mut line = vec![0; span.len as usize];
            file.read_exact(&mut line)?;
            Ok(line)
        })
        .collect()
}

/// Read back and deserialize one line found by `scan`.
pub fn read_record<T: DeserializeOwned>(path: &Path, span: Span) -> Result<T> {
    let lines = read_spans(path, &[span])?;
    Ok(serde_json::from_slice(&lines[0])?)
}

fn split(chunk: &[u8], base: u64) -> Vec<(Span, &[u8])> {
    let mut lines = Vec::new();
    let mut start = 0;
    for end in memchr::memchr_iter(b'\n', chunk).chain([chunk.len()]) {
        let line = &chunk[start..end];
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if !line.is_empty() {
            lines.push((
                Span {
                    offset: base + start as u64,
                    len: line.len() as u32,
                },
                line,
            ));
        }
        start = end + 1;
        if start >= chunk.len() {
            break;
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan_text(text: &str) -> Vec<(Span, String)> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("thread.jsonl");
        std::fs::write(&path, text).unwrap();
        let lines = scan(&path, |span, line| {
            Some((span, String::from_utf8(line.to_vec()).unwrap()))
        })
        .unwrap();
        let spans: Vec<_> = lines.iter().map(|(span, _)| *span).collect();
        let again = read_spans(&path, &spans).unwrap();
        for ((_, line), bytes) in lines.iter().zip(again) {
            assert_eq!(line.as_bytes(), bytes);
        }
        lines
    }

    #[test]
    fn keeps_order_and_offsets() {
        let text: String = (0..5000).map(|n| format!("{{\"n\":{n}}}\r\n\n")).collect();
        let lines = scan_text(&text);
        assert_eq!(lines.len(), 5000);
        assert!(
            lines
                .iter()
                .enumerate()
                .all(|(n, (_, line))| *line == format!("{{\"n\":{n}}}"))
        );
    }

    #[test]
    fn passes_an_unfinished_last_line() {
        let lines = scan_text("{}\n{\"a\":");
        assert_eq!(lines[1].1, "{\"a\":");
    }

    #[test]
    fn reads_lines_longer_than_a_chunk() {
        let long = "x".repeat(CHUNK + CHUNK / 2);
        let lines = scan_text(&format!("a\n{long}\nb\n"));
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[1].1.len(), long.len());
        assert_eq!(lines[2].1, "b");
    }
}
