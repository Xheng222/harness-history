# Harness History

Read and search your **Claude Code, Codex, and Antigravity** sessions in one desktop app.
Find a command you ran last week, see the diff it led to, or follow a subagent back to the
conversation that started it.

Harness History reads files on your computer. It works offline, requires no account, and has
an English and Chinese interface.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/session-dark.png">
  <img src="docs/images/session-light.png" alt="Sessions from three coding tools alongside a conversation with an expanded Rust diff">
</picture>

## Build and run

Install [Rust stable](https://rustup.rs/), [Bun](https://bun.sh/), and the
[Tauri 2 prerequisites](https://v2.tauri.app/start/prerequisites/) for your platform.
On Windows, install Microsoft C++ Build Tools with **Desktop development with C++** and WebView2.

From the repository root, build the app and installer.

```sh
bun install --frozen-lockfile
bun run build
```

The app opens your **real session history** by default, including in development.
You can [try the sample history](docs/maintenance.md#try-the-sample-history) first.

On Windows, run `target/release/harness-history.exe` or use the per-user installer in
`target/release/bundle/nsis/`. For development with hot reload, run `bun run dev`.

## Find a conversation

Choose a project or coding tool in the sidebar, then press `Ctrl K` to search the current list.
For example, `"cargo test" york` finds a title, message, or tool call containing both the phrase
and the word. Select **Work** to search just the steps between messages. The index includes
up to 64 KiB each of tool input and output.

Open a match to jump to it. Commands, file reads, edits, and reasoning fold into one row
between messages. Expand a row to see its steps, then open a step for the diff, terminal
output, code, or images. **Details** shows changed files, subagents, related sessions, and
token counts. When a resume command is available, you can copy it from the session menu.

## Manage sessions

| Action | What happens |
| --- | --- |
| **Back up to folder** | Save one `.tar.zst` archive per session, including its subagents. The originals stay in place. |
| **Import backup** | Restore archives to the corresponding tool, including on another computer. |
| **Export Markdown** | Save a readable conversation with a list of tool calls. The export omits tool output. |
| **Delete** | Move a session to **Trash**, where you can still read and search it. |
| **Restore** | Put the original files back without overwriting existing files. |
| **Delete permanently** | Remove the archive from **Trash**. Shared databases can retain records of the session. |

Before moving a session to Trash, the app unpacks the archive and checks it against the
original files. It refuses to move sessions in use or files another active session needs.
If a fork reads files from another session, backup and restore include that session too.
The app finishes or reverses interrupted moves the next time it starts.

Trash keeps sessions indefinitely by default. Set **Keep trash for** in **Settings** to
delete old archives automatically. When restoring older Claude Code files, the app updates
their modification times to keep Claude Code from expiring them immediately.

## Privacy and storage

The app only uses the network for cost estimates, which are off by default. When you enable
**Estimate costs**, the app downloads
[LiteLLM's public price table](https://github.com/BerriAI/litellm/blob/main/model_prices_and_context_window.json)
from GitHub. The request contains no session data. Estimates use current API prices and can
differ from your bill.

**Treat backups, exports, and the search index as private.** They can contain prompts, source
code, local paths, and credentials from tool output. Backup archives use compression without
encryption. Each archive contains `manifest.json` and the session files under `home/`.

| Data | Default location on Windows |
| --- | --- |
| Trash archives | `%APPDATA%\dev.harness-history\vault\trash` |
| Retention and cost settings | `%APPDATA%\dev.harness-history\state.json` |
| Search index and model prices | `%LOCALAPPDATA%\dev.harness-history\index` |

The app reads [Claude Code](docs/claude-code.md) from `~/.claude`, [Codex](docs/codex.md)
from `~/.codex`, and [Antigravity](docs/antigravity.md#homes-and-files) from its local
directories and T3 Code profiles. Override these locations with `CLAUDE_CONFIG_DIR`,
`CODEX_HOME`, and `ANTIGRAVITY_HOME`. Set `HARNESS_HISTORY_DATA` to relocate the trash,
settings, and index together.

## Shortcuts

| Keys | Action |
| --- | --- |
| `Ctrl K` | Search the current list |
| `Ctrl F` | Find in the open session |
| `↑` or `↓` | Previous or next session |
| `Alt ↑` or `Alt ↓` | Previous or next prompt |
| `Alt ←` | Return from a subagent |
| `Delete` | Move to Trash |
| `Ctrl A`, `Ctrl` + click, `Shift` + click | Select all, toggle one session, or select a range |
| `Ctrl B` or `Ctrl I` | Toggle the sidebar or details panel |

Drag the edge of a panel to resize it. Double-click the edge to reset its width.

## Contributing

The [architecture guide](docs/architecture.md) explains how the Rust adapters, shared
library, Tauri shell, and React UI fit together. The [maintenance guide](docs/maintenance.md)
covers local checks, format changes, and adding a new coding tool.

Use invented sessions in issues, tests, and screenshots. Include the app version, operating
system, and coding tool version when reporting a bug. Follow the
[security reporting guide](SECURITY.md) for vulnerabilities.

## License

The source code is available under the [MIT License](LICENSE). The Claude, Codex, and
Antigravity marks identify the supported products and belong to their respective owners.
