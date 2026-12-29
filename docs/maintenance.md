# Maintenance

How the app works is described in [architecture.md](architecture.md).

## Commands

| Command | Purpose |
| --- | --- |
| `bun install --frozen-lockfile` | Install the UI dependencies and Tauri CLI from `bun.lock` |
| `bun run dev` | App with hot reload of the page; Rust changes restart it |
| `bun run build` | Release build and installer in `target/release/bundle` |
| `cargo test --workspace` | All tests, and the types in `ui/src/bindings` |
| `cargo clippy --workspace --all-targets` | Lints |
| `cargo +nightly fmt` | Formatting. `rustfmt.toml` uses options that only nightly has |
| `bun run check` in `ui` | Type check of the page |

The [Windows workflow](../.github/workflows/check.yml) pins stable Rust for builds and Clippy
and nightly Rust for formatting. To reproduce a formatting difference, install the version
listed under `RUSTFMT_TOOLCHAIN` and run `cargo +<version> fmt --all -- --check`.

The workflow also runs the tests, checks the generated TypeScript bindings, and builds the UI.
To update the bindings, run `cargo test --workspace` and include the generated changes.

`format_strings` can break a long string inside of an escape such as `\n`, which changes the string
without an error. After formatting, look at the strings in the diff.

## Try the sample history

Close any running copy of Harness History first. A second launch brings the existing window
to the front, even when you supply different data directories.

After [building the app](../README.md#build-and-run), run this from the repository root in
PowerShell 7.4 or later on Windows. It copies the invented Codex sessions to a temporary
directory and sets all four paths for the new process only.

```powershell
$demo = [System.IO.Directory]::CreateTempSubdirectory().FullName
Copy-Item -LiteralPath crates/codex/tests/fixtures/home -Destination "$demo/codex" -Recurse
Start-Process -FilePath ./target/release/harness-history.exe -Environment @{
    CLAUDE_CONFIG_DIR = "$demo/claude"
    CODEX_HOME = "$demo/codex"
    ANTIGRAVITY_HOME = "$demo/antigravity"
    HARNESS_HISTORY_DATA = "$demo/data"
}
```

You should see two sessions in **All sessions**. Search for `ETags`, move the matching session
to **Trash**, and restore it. Close the app before removing the temporary directory.

## Test on copies

Set all four paths before testing a move, deletion, restore, or import. Any missing path
falls back to the corresponding real directory.

```sh
export CLAUDE_CONFIG_DIR=/path/to/copy/claude
export CODEX_HOME=/path/to/copy/codex
export ANTIGRAVITY_HOME=/path/to/copy/antigravity
export HARNESS_HISTORY_DATA=/path/to/data      # vault, state, index, prices
target/quick/harness-history.exe
```

- A copy of a Claude home needs `projects`, and for complete sessions `file-history`, `tasks` and
  `session-env`. Copy times with the files (`cp -p`), since they decide about retention.
- To run next to the installed app, build with
  `TAURI_CONFIG='{"identifier":"dev.harness-history.test"}'`.

A build that behaves like the release but is compiled in seconds, with the page inside:

```sh
cd ui && bun run build && cd ..
cargo build --profile quick -p harness-history --features tauri/custom-protocol
```

Without `tauri/custom-protocol` the executable looks for the Vite server and shows an empty window.

To drive the page from a script or to measure it, start the app with
`WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9333` and a
`WEBVIEW2_USER_DATA_FOLDER` of its own, and connect any client of the Chrome DevTools Protocol. The
developer tools have no key, because the keys of the browser are off.

## When a harness changes its format

Signs are missing titles or messages, calls that stay pending, sub agents listed as sessions, or
threads under "Could not be read" in the settings.

1. Check the adapter against real history. This only reads:

   ```sh
   cargo run --profile quick -p hh-probe -- claude check            # every thread, every detail
   cargo run --profile quick -p hh-probe -- claude show <thread>    # items, one per line
   cargo run --profile quick -p hh-probe -- claude detail <thread> <item>
   cargo run --profile quick -p hh-probe -- claude files <session>  # what would be moved
   ```

2. Write a test with an invented record of the new shape. Real history never goes into the
   repository.
3. Change the adapter. Keep reading the old shape, since old sessions stay on disk.
4. Raise `revision` in `HarnessInfo`, or indexed threads keep their old summary and text.
5. Update [claude-code.md](claude-code.md), [codex.md](codex.md) or
   [antigravity.md](antigravity.md) in the same commit.

New files of a session on disk belong into `footprint`. When one is missing there, deleting leaves it
behind. When something shared is in there, deleting takes it away from other sessions.

## Adding a harness

1. A crate that implements `Adapter`, with tests over invented history.
2. The crate in `[workspace.dependencies]`, in `adapters()` of `app/src/main.rs`, and in
   `crates/probe`.
3. Its mark in `marks` of `ui/src/icons.tsx`, and the color in `ui/src/styles/base.css`.
4. A format document next to the others.

What an adapter has to get right beyond the text of its threads:

- `discover` runs on every refresh and must not read whole threads.
- `live` fails when it cannot tell. A wrong "no" lets a session be moved while it is written.
- `base` names a thread of another session whose file is needed.
- `traces` is needed when the harness keeps databases about its sessions. The harness deletes from them,
  never the adapter.
- `spending` adds up to `Head::usage`, and every request in it has its own model and prompt length.
- `footprint` gives the same answer after a session was unpacked into an empty home. Restoring and
  importing check this.

## Numbers to raise

| Number | When | Effect |
| --- | --- | --- |
| `revision` in `HarnessInfo` | `load` gives another result for the same file | Threads of this harness are indexed again |
| `VERSION` in `crates/library/src/index.rs` | The layout of the index changes | The index is rebuilt |
| `VERSION` in `crates/library/src/prices.rs` | The table of prices is read in another way | It is downloaded again |
| `FORMAT` in `crates/library/src/pack.rs` | The layout of packs changes | Older apps refuse the pack. Existing packs still have to be read |
| `version` in `Cargo.toml` | Release | Version of the app and its installer |

`Source`, `Summary` and `Head` are part of the manifest of every pack. New fields need
`#[serde(default)]`, and existing ones keep their names.

## Changing the page

- A new command is a method of `Library`, a function in `app/src/commands.rs`, its name in
  `generate_handler!`, and an entry in `ui/src/api.ts`. Its types derive `TS` with
  `#[ts(export)]`.
- Texts are in `ui/src/i18n.ts` in Chinese and English. The type check finds a missing one.
- Look at a change in light and dark, in a narrow window, and with long titles and paths.
- A thread can have tens of thousands of items. Work per item belongs to Rust, or to the rows that
  are on screen.

## Speed

`hh-probe <harness> bench` times discovery, indexing, and the largest thread. For the page, record
frames over the protocol above while a large thread scrolls.

Orders of magnitude for 900 MB of Claude Code history in 120 threads, on a desktop with a fast SSD:

| | |
| --- | --- |
| First index | 0.3 s |
| Refresh without changes | 15 ms |
| Open the largest thread | 0.1 s, 0.25 s until it is on screen |
| Search everything | 0.1 s |
| Scrolling | below 16 ms per frame |
| Memory of the app process | 85 MB |

## Release

1. Raise `version` in `Cargo.toml` and run the checks above.
2. `bun run build`. The installer is per user and needs no administrator.
3. Start `target/release/harness-history.exe` on copies: delete all sessions, restore them, and
   compare the files. Only the times of old files may differ, see `Adapter::retention`.
4. Start it on real history and read, search and scroll.

`app/icons/icon.svg` is the source of the app icon. `bun --bun tauri icon` generates the other
icons, including sizes the app does not use.

Store build icons and README screenshots as ordinary Git files so a fresh clone contains the
image bytes. If jj stores a new image in CDC, run `jj cdc remove <path>` before committing it.

## Problems and their causes

| What happens | Cause |
| --- | --- |
| The window turns blank and loses its buttons | WebView2 crashed. Close the window from the taskbar. With `RTSSHooks64.dll` in the crash report it was RivaTuner, where `msedgewebview2.exe` has to be excluded |
| "is in use" when a session is deleted | A program has one of its files open, often a harness or an editor |
| A session is shown but cannot be moved | Two files have its id, usually after a project folder was copied |
| The trash is not emptied | A file in the vault or a thread cannot be read. The settings name it |
| A session of Codex cannot be deleted for good | The message tells why: Codex is using it, is still indexing, or is too old. The session stays in the trash |
| `.harness-history` in a harness home | A move was interrupted. The next start finishes or undoes it |
| A session has no cost, or "at least" one | The price table does not know its models, or some of them |
| New Codex titles appear late | Its database is read without the write ahead log, so that nothing is written there |
| `linker stdout` warning in a debug build | Harmless output of the MSVC linker |
