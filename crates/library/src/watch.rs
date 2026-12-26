use std::sync::Arc;
use std::sync::Weak;
use std::sync::mpsc::RecvTimeoutError;
use std::sync::mpsc::channel;
use std::time::Duration;
use std::time::Instant;

use hh_core::Result;
use notify::RecursiveMode;
use notify::Watcher;

use crate::Library;

/// Quiet time after the last change before the catalog is refreshed.
const SETTLE: Duration = Duration::from_millis(400);
/// A running session writes all the time, so a refresh is not put off longer
/// than this.
const LONGEST: Duration = Duration::from_millis(1500);

/// Refresh the catalog when a harness writes to its history. Runs until the
/// library is gone.
pub fn watch(library: &Arc<Library>, changed: impl Fn() + Send + 'static) -> Result<()> {
    let (sender, receiver) = channel();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if event.is_ok_and(|event| !event.kind.is_access()) {
            let _ = sender.send(());
        }
    })?;
    for root in library.watch_roots() {
        // A root that cannot be watched is still read on a manual refresh.
        let _ = watcher.watch(&root, RecursiveMode::Recursive);
    }
    let library: Weak<Library> = Arc::downgrade(library);
    std::thread::Builder::new()
        .name("watch".into())
        .spawn(move || {
            let _watcher = watcher;
            // A very large session that is being written takes longer to read again, so it
            // is read less often.
            let mut took = Duration::ZERO;
            while receiver.recv().is_ok() {
                let first = Instant::now();
                while first.elapsed() < LONGEST.max(took * 20) {
                    match receiver.recv_timeout(SETTLE.max(took * 5)) {
                        Ok(()) => {}
                        Err(RecvTimeoutError::Timeout) => break,
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
                let Some(library) = library.upgrade() else {
                    return;
                };
                let has_changed = library.refresh().unwrap_or(false);
                // Without the time it had to wait for a batch.
                took = Duration::from_millis(library.catalog().stats.ms.into());
                if has_changed {
                    changed();
                }
            }
        })?;
    Ok(())
}
