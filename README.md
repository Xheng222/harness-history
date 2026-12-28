# Harness History

A desktop app to read, search and manage the session history that AI coding harnesses keep on
disk. It supports Claude Code, Codex and Antigravity.

## What it does

**Read**

- Sessions of all harnesses in one list, by project, with the number of prompts, sub agents,
  size and a mark for sessions that are open right now. The list follows the disk.
- Prompts and answers are in the foreground. The work between them (commands, edits, reads,
  thinking) is folded into one line and opens step by step, with diffs, highlighted code,
  terminal colors and images.
- Sub agents open as sessions of their own, and the way back stays visible. Compaction, model
  changes, interruptions and rewound branches are shown where they happened.
- A side panel lists facts, tokens, sub agents and changed files. An outline of all prompts
  unfolds at the right edge.
- On request it estimates what a session and each sub agent would cost by the current API prices. This
  is not a bill: a subscription is paid in another way.

**Search**

- Full text over titles, prompts, answers and tool input and output, in all sessions or in the
  open one. All words have to occur in one message; `"quotes"` search for a phrase.

**Manage**, for one session or a selection

| Action | Effect |
| --- | --- |
| Delete | Packs the session into one compressed file in the trash and removes it from the harness |
| Restore | Puts every file back where it was, byte for byte |
| Delete permanently | Removes a session from the trash, and lets the harness delete what its databases know about it |
| Back up, import | Writes the same pack into any folder, and puts it into its harness, also on another computer |
| Export | Writes the conversation as Markdown |

The trash is also the place to keep old sessions out of the way: they take a fraction of the space
there and can still be read and searched. Nothing in it is deleted, unless the settings tell after
how many days.

A session leaves its harness only after its pack was read back and compared. Sessions that are
in use, or that a fork still depends on, are refused; a fork is backed up and restored together
with the session it continues. Restoring never overwrites a file. During a move the files wait
in `.harness-history` inside the harness home, and a move that was interrupted is undone or
finished at the next start.

Claude Code deletes sessions by itself when they were not used for 30 days
(`cleanupPeriodDays` in its settings). A session in the trash is safe from that. An old session
that is restored counts as used on that day, so that it is not deleted right away.

## Privacy

Everything stays on the computer. There is no account and no server. The app uses the network only
when cost estimates are turned on in the settings, which they are not at first: then it downloads a
public [table of model prices](https://github.com/BerriAI/litellm) from GitHub, at most once a day
unless asked for, and sends nothing about sessions.

## Shortcuts

| Keys | Action |
| --- | --- |
| `Ctrl K` | Search all sessions |
| `Ctrl F` | Find in the open session |
| `↑` `↓` | Previous or next session |
| `Alt ↑` `Alt ↓` | Previous or next prompt |
| `Alt ←` | Back from a sub agent |
| `Delete` | Move to the trash |
| `Ctrl A`, `Ctrl` click, `Shift` click | Select sessions. While some are selected, a click is enough |
| `Ctrl B`, `Ctrl I` | Sidebar, details |

The edges between the panels can be dragged. A double click sets the usual width again.

## Where things are

| Path on Windows | Content |
| --- | --- |
| `%APPDATA%\dev.harness-history\vault` | The trash, one `.tar.zst` per session |
| `%APPDATA%\dev.harness-history\state.json` | Settings of the trash and of costs |
| `%LOCALAPPDATA%\dev.harness-history\index` | Search index and model prices, rebuilt when missing |

Claude Code is read from `$CLAUDE_CONFIG_DIR` or `~/.claude`, Codex from `$CODEX_HOME` or
`~/.codex`, and Antigravity from `$ANTIGRAVITY_HOME` or its standard and T3 Code profile
directories. `HARNESS_HISTORY_DATA` moves the data of the app itself into another folder.

A pack is a plain archive: `manifest.json`, then the files of the session below `home/` with
their paths relative to the home directory of the harness. `tar -xf` opens it without
this app.

## Build

Needs Rust, Bun and the [Tauri prerequisites](https://tauri.app/start/prerequisites/).

```sh
bun install
bun run dev      # with hot reload
bun run build    # installer in target/release/bundle
cargo test       # also writes the types in ui/src/bindings
```

## Structure

```text
crates/core         model of a thread, and the Adapter trait
crates/claude       adapter for Claude Code
crates/codex        adapter for Codex
crates/antigravity  adapter for Antigravity
crates/render       Markdown, code, terminal output and diffs to HTML
crates/library      list, index, search, vault, and the views the page shows
crates/probe        command line tool to check an adapter against a real home
app                 Tauri shell and its commands
ui                  React page
```

An adapter tells which threads a harness has on disk, what they say, and which files belong to a
session. Everything else is written once on top of it, so a new harness is one crate.

- [Architecture](docs/architecture.md): how the parts work together, and what must hold when
  sessions are moved
- [Maintenance](docs/maintenance.md): commands, trying things out safely, format changes, new
  harnesses, releases
- Formats on disk: [Claude Code](docs/claude-code.md), [Codex](docs/codex.md),
  [Antigravity](docs/antigravity.md)
