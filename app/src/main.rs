#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod prices;

use std::path::PathBuf;
use std::sync::Arc;

use hh_antigravity::Antigravity;
use hh_claude::Claude;
use hh_codex::Codex;
use hh_core::Adapter;
use hh_library::Library;
use tauri::Emitter;
use tauri::Manager;
use tauri::UriSchemeResponder;
use tauri::WebviewWindowBuilder;
use tauri::http::Response;
use tauri::http::StatusCode;
use tauri::http::header;

/// Overrides where the app keeps its own data, for trying it out without
/// touching the real trash.
const DATA_DIR: &str = "HARNESS_HISTORY_DATA";

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(
            tauri_plugin_window_state::Builder::new()
                .with_state_flags(window_state())
                .build(),
        )
        .register_asynchronous_uri_scheme_protocol("image", |context, request, responder| {
            let library = context.app_handle().state::<Arc<Library>>().inner().clone();
            let path = request.uri().path().trim_start_matches('/').to_owned();
            tauri::async_runtime::spawn_blocking(move || image(&library, &path, responder));
        })
        .setup(|app| {
            let (data, cache) = match std::env::var_os(DATA_DIR) {
                Some(folder) => (PathBuf::from(&folder), PathBuf::from(folder).join("cache")),
                None => (
                    app.path().app_data_dir()?,
                    app.path().app_cache_dir()?.join("index"),
                ),
            };
            let library = Arc::new(Library::open(adapters(), &data, &cache));
            app.manage(library.clone());
            let config = &app.config().app.windows[0];
            // The page has its own menu for text fields, which has to paste.
            WebviewWindowBuilder::from_config(app.handle(), config)?
                .enable_clipboard_access()
                .build()?;
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                let _ = hh_library::watch(&library, move || drop(handle.emit("changed", ())));
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::snapshot,
            commands::refresh,
            commands::empty_expired,
            commands::thread,
            commands::detail,
            commands::saved_output,
            commands::text,
            commands::search,
            commands::find,
            commands::discard,
            commands::restore,
            commands::delete,
            commands::back_up,
            commands::import,
            commands::set_keep_days,
            commands::set_estimates,
            commands::update_prices,
            commands::export_markdown,
            commands::reveal,
            commands::open_link,
        ])
        .run(tauri::generate_context!())
        .expect("the window could not be created");
}

fn adapters() -> Vec<Arc<dyn Adapter>> {
    let claude = Claude::default_home().map(|home| Arc::new(Claude::new(home)) as Arc<dyn Adapter>);
    let codex = Codex::default_home().map(|home| Arc::new(Codex::new(home)) as Arc<dyn Adapter>);
    let antigravity = Antigravity::default_homes()
        .into_iter()
        .map(|home| Arc::new(Antigravity::new(home)) as Arc<dyn Adapter>);
    claude.into_iter().chain(codex).chain(antigravity).collect()
}

/// Everything but visibility: the page shows the window once it has painted.
fn window_state() -> tauri_plugin_window_state::StateFlags {
    use tauri_plugin_window_state::StateFlags;
    StateFlags::SIZE | StateFlags::POSITION | StateFlags::MAXIMIZED
}

/// Embedded images are served as files, so that they never pass through JSON.
fn image(library: &Library, path: &str, responder: UriSchemeResponder) {
    let response = Response::builder();
    let blob = percent_decode(path).and_then(|src| library.image(&src).ok());
    let response = match blob {
        Some(blob) => response
            .header(header::CONTENT_TYPE, blob.media_type)
            .header(header::CACHE_CONTROL, "max-age=31536000, immutable")
            .body(blob.bytes),
        None => response.status(StatusCode::NOT_FOUND).body(Vec::new()),
    };
    if let Ok(response) = response {
        responder.respond(response);
    }
}

fn percent_decode(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        if byte == b'%' {
            let hex = std::str::from_utf8(tail.get(..2)?).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            rest = &tail[2..];
        } else {
            bytes.push(byte);
            rest = tail;
        }
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::percent_decode;

    #[test]
    fn decodes_addresses() {
        assert_eq!(percent_decode("a%7Cb%2Fc").as_deref(), Some("a|b/c"));
        assert_eq!(percent_decode("a%7"), None);
    }
}
