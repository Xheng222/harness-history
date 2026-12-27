use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::File;
use std::io::BufRead;
use std::io::BufReader;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;
use std::io::{self};
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::RwLock;

use hh_core::Context;
use hh_core::Result;
use hh_core::Source;
use hh_core::Span;
use hh_core::jsonl;
use rayon::prelude::*;

#[derive(Default)]
pub(crate) struct Thread {
    pub segments: Vec<Segment>,
    pub other_files: Vec<PathBuf>,
    pub cwd: Option<String>,
    pub forked_from: Option<String>,
    pub skip: u64,
    pub legacy_skip: bool,
    pub image_indices: Arc<RwLock<HashMap<u64, usize>>>,
    pub mailbox: Arc<crate::mail::Mailbox>,
}

#[derive(Clone)]
pub(crate) struct Segment {
    pub path: PathBuf,
    pub end: Option<u64>,
}

pub(crate) fn compressed(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "zst")
}

pub(crate) fn reader(path: &Path) -> io::Result<BufReader<Box<dyn Read>>> {
    let file = File::open(path)?;
    let input: Box<dyn Read> = if compressed(path) {
        Box::new(zstd::Decoder::new(file)?)
    } else {
        Box::new(file)
    };
    Ok(BufReader::new(input))
}

pub(crate) fn header(path: &Path) -> Result<Vec<u8>> {
    let mut line = Vec::new();
    reader(path)?.take(2 << 20).read_until(b'\n', &mut line)?;
    Ok(line)
}

// Reverts start a new file for the same thread. Give each its own range of
// logical offsets.
pub(crate) const SEGMENT: u64 = 1 << 48;

impl Thread {
    pub fn single(path: &Path) -> Self {
        Self {
            segments: vec![Segment {
                path: path.to_owned(),
                end: None,
            }],
            ..Self::default()
        }
    }

    pub fn scan<T: Send>(
        &self,
        index: usize,
        parse: impl Fn(Span, &[u8]) -> Option<T> + Sync,
    ) -> Result<Vec<T>> {
        let path = &self.segments[index].path;
        let base = SEGMENT * index as u64;
        let mut prefix = 0;
        if index == 0 && self.legacy_skip {
            let mut input = reader(path)?;
            for _ in 0..self.skip {
                let n = input.skip_until(b'\n')?;
                if n == 0 {
                    break;
                }
                prefix += n as u64;
            }
        }
        let parse = |span: Span, line: &[u8]| {
            if span.offset > 0 && span.offset < prefix {
                None
            } else {
                parse(span, line)
            }
        };
        if !compressed(path) {
            return jsonl::scan(path, |mut span, bytes| {
                span.offset += base;
                parse(span, bytes)
            });
        }

        let mut input = reader(path)?;
        let mut bytes = Vec::new();
        let mut offset = base;
        let mut records = Vec::new();
        loop {
            let mut lines = Vec::new();
            while bytes.len() < 16 << 20 {
                let start = bytes.len();
                if input.read_until(b'\n', &mut bytes)? == 0 {
                    break;
                }
                let line = &bytes[start..];
                let line = line.strip_suffix(b"\n").unwrap_or(line);
                let line = line.strip_suffix(b"\r").unwrap_or(line);
                if !line.is_empty() {
                    lines.push((start, line.len()));
                }
            }
            if bytes.is_empty() {
                return Ok(records);
            }
            records.par_extend(lines.into_par_iter().filter_map(|(start, len)| {
                let span = Span {
                    offset: offset + start as u64,
                    len: len as u32,
                };
                parse(span, &bytes[start..start + len])
            }));
            offset += bytes.len() as u64;
            bytes.clear();
        }
    }

    pub fn read(&self, source: &Source, span: Span) -> Result<Vec<u8>> {
        let index = (span.offset / SEGMENT) as usize;
        let span = Span {
            offset: span.offset % SEGMENT,
            ..span
        };
        let path = &self
            .segments
            .get(index)
            .context("unknown rollout segment")?
            .path;
        if !compressed(path) {
            return Ok(jsonl::read_spans(path, &[span])?.remove(0));
        }
        // Zstd cannot seek. Keep the decoder and a window of nearby decoded bytes.
        thread_local! {
            static LAST: RefCell<Option<Window>> = const { RefCell::new(None) };
        }
        LAST.with_borrow_mut(|cache| {
            let mut window = match cache.take() {
                Some(w) if w.matches(path, source) && w.offset <= span.offset => w,
                _ => Window::new(path, source)?,
            };
            let data = window.read(span)?;
            *cache = Some(window);
            Ok(data)
        })
    }
}

struct CompressedInput {
    path: PathBuf,
    position: u64,
}

impl Read for CompressedInput {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // Archiving needs exclusive access as soon as a worker finishes a read.
        let mut file = File::open(&self.path)?;
        file.seek(SeekFrom::Start(self.position))?;
        let read = file.read(buf)?;
        self.position += read as u64;
        Ok(read)
    }
}

struct Window {
    modified: i64,
    bytes: u64,
    input: zstd::Decoder<'static, BufReader<CompressedInput>>,
    offset: u64,
    data: Vec<u8>,
}

impl Window {
    fn new(path: &Path, source: &Source) -> io::Result<Self> {
        let input = CompressedInput {
            path: path.to_owned(),
            position: 0,
        };
        Ok(Self {
            modified: source.modified,
            bytes: source.bytes,
            input: zstd::Decoder::with_buffer(BufReader::with_capacity(1 << 20, input))?,
            offset: 0,
            data: Vec::new(),
        })
    }

    fn matches(&self, path: &Path, source: &Source) -> bool {
        self.input.get_ref().get_ref().path == path
            && self.modified == source.modified
            && self.bytes == source.bytes
    }

    fn read(&mut self, span: Span) -> Result<Vec<u8>> {
        let mut start = (span.offset - self.offset) as usize;
        let len = span.len as usize;
        if start + len > self.data.len() {
            let skip = start.saturating_sub(self.data.len());
            if skip > 0 {
                io::copy(&mut self.input.by_ref().take(skip as u64), &mut io::sink())?;
                self.data.clear();
            } else {
                self.data.drain(..start);
            }
            start = 0;
            self.offset = span.offset;
            let read = (len - self.data.len()).max(2 << 20);
            io::copy(&mut self.input.by_ref().take(read as u64), &mut self.data)?;
        }
        Ok(self
            .data
            .get(start..start + len)
            .context("invalid rollout span")?
            .to_vec())
    }
}
