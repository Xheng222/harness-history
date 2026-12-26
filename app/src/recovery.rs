//! Brings the page back when the process that shows it dies.
//!
//! Overlay and capture tools load themselves into every process that draws, and WebView2 does
//! not always survive that. The window would stay open without content.

use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager, WebviewWindow};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_PROCESS_FAILED_KIND, COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
};
use webview2_com::ProcessFailedEventHandler;

/// How often the app was restarted right after its start. Handed on to the next process.
const RESTARTS: &str = "HARNESS_HISTORY_RESTARTS";
const MOST_RESTARTS: u32 = 5;
/// After this time a failure has nothing to do with the start.
const SETTLED: Duration = Duration::from_secs(30);

pub fn watch(window: &WebviewWindow) -> tauri::Result<()> {
    let app = window.app_handle().clone();
    let started = Instant::now();
    window.with_webview(move |webview| {
        let handler = ProcessFailedEventHandler::create(Box::new(move |page, args| {
            let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
            if let Some(args) = args {
                // SAFETY: `kind` outlives the call.
                unsafe { args.ProcessFailedKind(&mut kind)? };
            }
            match kind {
                COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => restart(&app, started),
                COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => {
                    if let Some(page) = page {
                        // SAFETY: called on the thread that owns the page.
                        unsafe { page.Reload()? };
                    }
                }
                // WebView2 replaces the other processes itself.
                _ => {}
            }
            Ok(())
        }));
        let mut token = 0;
        // SAFETY: `with_webview` runs this on the thread that owns the page.
        unsafe {
            if let Ok(page) = webview.controller().CoreWebView2() {
                let _ = page.add_ProcessFailed(&handler, &mut token);
            }
        }
    })
}

fn restart(app: &AppHandle, started: Instant) {
    let restarts = match std::env::var(RESTARTS) {
        Ok(count) if started.elapsed() < SETTLED => count.parse().unwrap_or(0),
        _ => 0,
    };
    if restarts >= MOST_RESTARTS {
        return app.exit(1);
    }
    // SAFETY: the process ends right after this, and nothing else reads its environment.
    unsafe { std::env::set_var(RESTARTS, (restarts + 1).to_string()) };
    app.request_restart();
}
