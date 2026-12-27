//! What the page can ask for. Every command runs off the main thread.

use std::panic::AssertUnwindSafe;
use std::panic::catch_unwind;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use hh_library::BlockView;
use hh_library::Field;
use hh_library::Found;
use hh_library::FoundItem;
use hh_library::Library;
use hh_library::Outcome;
use hh_library::Snapshot;
use hh_library::ThreadView;
use tauri::AppHandle;
use tauri::State;
use tauri::async_runtime::Mutex;
use tauri::ipc::Channel;
use tauri_plugin_opener::OpenerExt;

use crate::prices;

type Shared<'a> = State<'a, Arc<Library>>;
type Reply<T> = Result<T, String>;

/// The page waits for an answer in every case, even when a parser fails on a
/// strange file.
fn reply<T>(work: impl FnOnce() -> anyhow::Result<T>) -> Reply<T> {
    catch_unwind(AssertUnwindSafe(work))
        .unwrap_or_else(|_| Err(anyhow::anyhow!("internal error")))
        .map_err(|error| format!("{error:#}"))
}

/// Read the disk and return the whole list. Unchanged threads come from the
/// index.
#[tauri::command(async)]
pub fn refresh(library: Shared) -> Reply<Snapshot> {
    reply(|| library.refresh().map(|_| library.snapshot()))
}

/// Delete what was in the trash for too long. Returns whether the list changed.
#[tauri::command(async)]
pub fn empty_expired(library: Shared) -> Reply<bool> {
    reply(|| library.empty_expired())
}

/// The list as it was last read.
#[tauri::command(async)]
pub fn snapshot(library: Shared) -> Snapshot {
    library.snapshot()
}

#[tauri::command(async)]
pub fn thread(library: Shared, key: &str, thread: Option<&str>) -> Reply<ThreadView> {
    reply(|| library.thread(key, thread))
}

#[tauri::command(async)]
pub fn detail(
    library: Shared,
    key: &str,
    thread: &str,
    item: u32,
    full: bool,
) -> Reply<Vec<BlockView>> {
    reply(|| library.detail(key, thread, item, full))
}

#[tauri::command(async)]
pub fn saved_output(library: Shared, key: &str, thread: &str, item: u32) -> Reply<String> {
    reply(|| library.saved_output(key, thread, item))
}

#[tauri::command(async)]
pub fn text(library: Shared, key: &str, thread: &str, item: u32) -> Reply<String> {
    reply(|| library.text(key, thread, item))
}

#[tauri::command(async)]
pub fn search(
    library: Shared,
    text: &str,
    field: Option<Field>,
    keys: Vec<String>,
) -> Option<Vec<Found>> {
    library.search(text, field, &keys)
}

#[tauri::command(async)]
pub fn find(library: Shared, key: &str, thread: &str, text: &str) -> Reply<Vec<FoundItem>> {
    reply(|| library.find(key, thread, text))
}

#[tauri::command(async)]
pub fn discard(
    library: Shared,
    keys: Vec<String>,
    progress: Channel<usize>,
) -> Reply<Vec<Outcome>> {
    reply(|| library.discard(&keys, |done| drop(progress.send(done))))
}

#[tauri::command(async)]
pub fn restore(
    library: Shared,
    keys: Vec<String>,
    progress: Channel<usize>,
) -> Reply<Vec<Outcome>> {
    reply(|| library.restore(&keys, |done| drop(progress.send(done))))
}

#[tauri::command(async)]
pub fn delete(library: Shared, keys: Vec<String>, progress: Channel<usize>) -> Reply<Vec<Outcome>> {
    reply(|| library.delete(&keys, |done| drop(progress.send(done))))
}

#[tauri::command(async)]
pub fn back_up(
    library: Shared,
    keys: Vec<String>,
    folder: PathBuf,
    progress: Channel<usize>,
) -> Reply<Vec<Outcome>> {
    reply(|| library.back_up(&keys, &folder, |done| drop(progress.send(done))))
}

#[tauri::command(async)]
pub fn import(library: Shared, paths: Vec<PathBuf>) -> Reply<Vec<Outcome>> {
    reply(|| library.import(&paths))
}

#[tauri::command(async)]
pub fn set_keep_days(library: Shared, days: Option<u32>) -> Reply<()> {
    reply(|| library.set_keep_days(days))
}

#[tauri::command(async)]
pub fn set_estimates(library: Shared, estimates: bool) -> Reply<()> {
    reply(|| library.set_estimates(estimates))
}

/// Look for new prices, unless the user does not want estimates or has fresh
/// ones. Returns whether it looked.
#[tauri::command]
pub async fn update_prices(library: Shared<'_>, now: bool) -> Reply<bool> {
    // One after the other, so that an old answer never replaces a new one.
    static TURN: Mutex<()> = Mutex::const_new(());
    let _turn = TURN.lock().await;
    let Some(known) = library.prices_due(now) else {
        return Ok(false);
    };
    let is_wanted = || library.prices_due(true).is_some();
    let download = prices::download(known, is_wanted).await;
    reply(|| library.update_prices(download?)).map(|()| true)
}

#[tauri::command(async)]
pub fn export_markdown(library: Shared, key: &str, thread: &str, path: PathBuf) -> Reply<()> {
    reply(|| {
        let text = library.export_markdown(key, thread)?;
        std::fs::write(&path, text).context("write the file")
    })
}

/// Show a file in the file manager.
#[tauri::command(async)]
pub fn reveal(app: AppHandle, path: &str) -> Reply<()> {
    let path = Path::new(path);
    if !path.exists() {
        return Err(format!("{} does not exist", path.display()));
    }
    app.opener()
        .reveal_item_in_dir(path)
        .map_err(|error| error.to_string())
}

/// Open a link of a message in the browser. Links to files are shown in the
/// file manager and never started.
#[tauri::command(async)]
pub fn open_link(app: AppHandle, url: &str) -> Reply<()> {
    if ["https://", "http://", "mailto:"]
        .iter()
        .any(|scheme| url.starts_with(scheme))
    {
        return app
            .opener()
            .open_url(url, None::<&str>)
            .map_err(|error| error.to_string());
    }
    let path = url.strip_prefix("file:///").unwrap_or(url);
    // `src/main.rs:12` and `src/main.rs#L12` name a line.
    let path = path.split('#').next().unwrap_or(path);
    let without_line = path.trim_end_matches(|char: char| char.is_ascii_digit() || char == ':');
    let existing = [path, without_line]
        .into_iter()
        .find(|path| Path::new(path).exists());
    reveal(app.clone(), existing.unwrap_or(path))
}
