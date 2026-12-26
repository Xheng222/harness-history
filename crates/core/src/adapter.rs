use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde::Serialize;
use ts_rs::TS;

use crate::Result;
use crate::blob::Blob;
use crate::model::BlobRef;
use crate::model::Block;
use crate::model::Item;
use crate::model::Source;
use crate::model::Transcript;

/// Identity of a harness.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HarnessInfo {
    /// Stable key stored in the index and in archives, such as `claude`.
    pub id: String,
    /// Product name shown to the user.
    pub name: String,
    /// Raised whenever `load` starts to produce different results for the same
    /// file, so that indexed summaries and search text are rebuilt.
    pub revision: u32,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct LoadOptions {
    /// Fill `ToolCall::text` with the searchable input and output of each call.
    /// Off when a thread is opened for reading, on when it is indexed.
    pub tool_text: bool,
}

/// Reads the history one harness keeps under its home directory.
///
/// An adapter describes data and never moves or deletes session files. Whatever
/// differs between harnesses stays behind this trait; catalog, search, archive,
/// trash and UI are written once on top of it.
///
/// Implementations are used from many threads at once. A harness may be
/// appending to a file while it is read, so a truncated last line is normal and
/// must be skipped, and an unknown record type must be ignored instead of
/// failing the thread.
pub trait Adapter: Send + Sync {
    fn info(&self) -> HarnessInfo;

    fn home(&self) -> &Path;

    /// The same adapter over another home directory. An archived session is
    /// unpacked into a directory that mirrors the home layout and read through
    /// this.
    fn at(&self, home: &Path) -> Arc<dyn Adapter>;

    /// Existing directories in which a change means that the history changed.
    fn watch_roots(&self) -> Vec<PathBuf>;

    /// Every thread on disk, main and sub agent. Runs on each refresh, so it is
    /// limited to directory walks, stats, and small side files or databases.
    fn discover(&self) -> Result<Vec<Source>>;

    /// Sessions that are open in a running process of the harness. Asked again
    /// for every session that is about to leave the harness, so an adapter that
    /// can answer without `discover` should.
    fn live(&self) -> Result<HashSet<String>> {
        let sources = self.discover()?.into_iter();
        Ok(sources
            .filter(|source| source.live)
            .map(|source| source.session)
            .collect())
    }

    /// Parse one thread completely, in chronological order.
    fn load(&self, source: &Source, options: LoadOptions) -> Result<Transcript>;

    /// Everything behind one item: the full input and output of a tool call, or
    /// the body of a notice. Reads only `item.spans`.
    fn detail(&self, source: &Source, item: &Item) -> Result<Vec<Block>>;

    /// Decode an embedded image.
    fn blob(&self, source: &Source, blob: &BlobRef) -> Result<Blob>;

    /// Files and directories owned by a session, relative to `home`. `sources`
    /// are all threads of that session. Shared files, such as a global prompt
    /// history, are left out. A session that was unpacked into an empty home
    /// must have the same footprint there.
    fn footprint(&self, sources: &[&Source]) -> Result<Vec<PathBuf>>;

    /// Age at which the harness deletes sessions by itself, judged by the time
    /// of their files.
    fn retention(&self) -> Option<Duration> {
        None
    }

    /// Shell command that continues the session in its harness.
    fn resume_command(&self, session: &str) -> Option<String>;
}
