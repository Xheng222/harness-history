# Architecture

```text
  ~/.claude      ~/.codex     ~/.gemini/antigravity*
      │              │                  │
 crates/claude  crates/codex   crates/antigravity    implement Adapter from crates/core
      └──────────────┼──────────────────┘
              crates/library ── crates/render
                     │  commands, events, image:
                    app                              Tauri window
                     │
                     ui                              React page
```

Dependencies point to `crates/core` only: an adapter knows neither the library nor the other
adapter, and the library knows harnesses only as `dyn Adapter`. The list of adapters is in
`app/src/main.rs`.

Everything that needs a decision happens in Rust. The page shows views that are already grouped,
counted and rendered, and sends back keys.

## Adapters

An adapter answers which threads are on disk (`discover`), what one of them says (`load`, `detail`,
`blob`), which files belong to a session (`footprint`), and which sessions are open right now
(`live`). It never changes a session file or a database.

Words used throughout the code:

| Word | Meaning |
| --- | --- |
| Harness | Claude Code, Codex, Antigravity |
| Thread | One conversation in its own file, of the user or of a sub agent |
| Session | A main thread with all sub agents below it. The unit that is listed and moved |
| Base | A thread of another session that this one continues from, such as after a fork |
| Item | One step of a thread: prompt, reply, thinking, tool call, notice |
| Span | Position of a record in the thread file |
| Shelf | `active` in the harness, or `trash` |
| Pack | A session in one `.tar.zst` file. Every session in the trash is one |

The page says *session* for threads of sub agents too.

`load` keeps the conversation and one line per tool call. The input and output of a call stay in the
file and are read through the spans of the item when it is opened. This keeps a thread of hundreds
of megabytes small in memory and quick to show.

The formats of the harnesses are described in [claude-code.md](claude-code.md),
[codex.md](codex.md) and [antigravity.md](antigravity.md).

## Listing

`Library::refresh` builds a new `Catalog` and replaces the old one as a whole:

1. Each adapter lists its threads with size and time. This reads no thread.
2. A thread is looked up in the index by `harness:id:bytes:modified`. Only new and changed ones are
   parsed, in parallel, largest first.
3. Threads are grouped into sessions. The packs of the vault are added from their manifests.
4. Thread references are resolved within each harness to show direct links between sessions on
   either shelf. `Head::forked_from` gives the origin of a fork. `Source::base` identifies files
   it needs. A link can have both roles. The same lookup gives `Catalog::needing` and the
   deletion warnings in the inspector.

The watcher starts a refresh when a harness writes, after 400 ms of quiet and at the latest after
1.5 s. Both grow with the time a refresh takes, so that a huge session in use does not keep the disk
busy. The page is told only when the list really changed.

A thread or pack that cannot be read never stops a refresh. It is reported in `Stats::problems`, and
parser panics are caught at this point.

## Reading

`Library::thread` parses a thread again and returns a `ThreadView`: rendered items, and `sections`
that fold the work between two messages into one row. The last four parsed threads are kept, because
every detail and image needs the spans of its thread.

- HTML is made in `crates/render` only and escapes everything it does not produce itself. The page
  inserts it as it is, and the content security policy forbids scripts from anywhere else.
- Detail blocks are cut at 200 KB until the reader asks for all of it.
- Images are served through the `image:` scheme as bytes and never pass through JSON.
- A packed session is unpacked into the cache and read by the same adapter over that folder
  (`Adapter::at`).

## Searching

The index holds one compressed file per thread with all its text and a table that maps positions to
items. A search unpacks these files in parallel in memory and scans them for each word; all words have
to occur in one item. There is no inverted index: scanning is fast enough for hundreds of megabytes of
text and finds parts of words in any language.

Tool input and output are included up to 64 KB each, everything else as a whole. Images are left out.
The size of the index has no fixed limit: it grows with the text of the sessions on both shelves.

## Costs

A cost is an estimate from tokens and public API prices. What a harness records about costs itself is
not read, so all sessions are measured the same way.

An adapter gives the tokens of a thread as `Spending`: added up by model, by fast or priority mode, and by
the length of the prompt, since these decide the price. They are part of the summary in the index. The
prices are applied when the page asks for sessions (`Prices::cost`), so new prices need no new index.

- Everything is off until the user turns it on. Before that no cost is computed and nothing is
  downloaded: `Library::prices_due` is the only way to a download and answers with nothing.
- The table comes from LiteLLM on GitHub (`app/src/prices.rs`). This is the only network request of the
  app. It carries nothing but the tag of the table that is there already. It happens at the start when
  the last one was more than a day ago, when estimates are turned on, and when the user asks for it.
- Downloads run one after the other. One that fails, has no prices in it, or ends after estimates were
  turned off leaves the old table in place. Prices that make no sense count as missing.
- `Cost::is_partial` says that a cost is the least it can be: tokens of a model without a known price are
  left out, and fast requests of a model without a fast price count as normal ones. When no price is
  known at all, there is no cost.
- Old sessions are estimated by the prices of today. Requests that a harness does not write into the
  thread are missing.

## Keeping

The rule behind everything here: **at every moment a complete copy of the session exists, either in
the harness or in the vault.** Nothing is overwritten, and a failure in the middle is undone or
finished at the next start.

Moving out of a harness (`Vault::store`):

1. Write the pack under a temporary name, unpack it again, compare the hash of every file, and let
   the adapter confirm that the files are one session.
2. Rename the original files into `.harness-history/leaving` inside the harness home. A file that is
   in use fails here, and all are put back.
3. Open each of them without sharing and check that it is what was packed.
4. Give the pack its name.
5. Mark the originals as done and delete them.

Moving back (`transit::arrive`) unpacks into `.harness-history/arriving`, compares with what is there
already, and renames the files into place, the main thread last. An imported backup goes the same way:
it is checked, admitted to the trash and restored from there.

Deleting for good (`farewell.rs`) removes the pack. A harness that also keeps records in databases
deletes them itself before, since only it knows their layout and who is using them
(`Adapter::traces`). It finds a session by its files, and gets them in a temporary folder that stands in
for its home and holds nothing else, so that it cannot reach the files of another session. When the
harness refuses, the session stays in the trash. Moving into the trash leaves these records alone: a
restored session is what it was before.

What was in the trash for longer than the user keeps it is deleted the same way, once per run and after
the list is on the screen (`Library::empty_expired`). `Outcome::leftover` tells the page about records
that nothing could delete.

`transit::recover` runs at the start. Files in `leaving` are deleted only when they are marked as
done or their pack holds all of them; otherwise they return to the harness.

Things that follow from the rule and are easy to break:

- `disk::move_new` never replaces a file. Use it instead of `fs::rename` wherever the target could
  exist.
- `disk::entries` treats a folder that cannot be read as an error. An empty answer would mean that
  nothing is there.
- Paths from a manifest are untrusted. They are checked when it is read, links are refused, and a
  pack has to hold exactly the files that the adapter assigns to the session.
- A session that others continue from stays, or goes together with them (`Catalog::needing`,
  `Catalog::bases`). Batches are ordered by `in_order`.
- Nothing is deleted for good while a pack or the home of a harness is unreadable, since a session in
  there may depend on what would be deleted.
- When the harness has a copy of a session again, or another session on any shelf has one of its threads,
  the records belong to that one. Then only the pack is removed.
- The threads to delete are taken from the files of a pack and not from its manifest.
- `changing` orders changes within the app, the `lock` file in the vault between processes.

A session that is left alone on purpose returns a `Refusal`. The page has a sentence for each of
them; every other error is shown as it is.

## Data of the app

| | Content | When it is lost |
| --- | --- | --- |
| `vault/` | Packs in `trash/` | Deleted sessions cannot be restored |
| `state.json` | Days until a session in the trash is deleted, whether costs are estimated | Everything in the trash is kept, and there are no estimates |
| `index/` in the cache | Summaries, search text, unpacked sessions | Rebuilt |
| `index/prices.json` | Prices of models | Downloaded again when estimates are on |

A pack is a tar in zstd: `manifest.json`, then the files below `home/` with the paths they had in the
harness home. The manifest names the harness, the session, the threads with their summaries, and
each file with size and time.

## Page

- `store.ts` holds one state object outside of React. Everything that needs a command goes through
  `actions.ts`. Answers can arrive in another order than they were asked for, so each kind of request
  has a ticket and late answers are dropped.
- `bindings/` is generated from the Rust types by `cargo test`.
- `VirtualList` draws the session list. Its rows have known heights and are placed by transform, so
  that they glide when others leave. The thread uses `virtua`, which measures its rows.
- A position in a thread is a `Place`: a section and the distance from its start. The height of a row is
  a guess until it was on the screen, so pixels from the top do not lead back to the same place. `goTo`
  in `Thread.tsx` is the only way to jump. `glide.ts` moves there like the browser would. The smooth
  scrolling of `virtua` is not used, because it leaves the positions shifted.
- What the reader opened in a thread lives in `reading.ts`, because rows are unmounted when they
  leave the screen.
- Search words are marked with the CSS Custom Highlight API, which leaves the document alone.
- `Resizer` changes the width of a panel. While it is dragged only a CSS variable changes, and nothing
  is rendered.
- `ErrorBoundary` shows the error and a button to load the page again when drawing fails.
- `pageMenu.ts` replaces the menu of the browser everywhere, and `tauri.conf.json` turns its keys off.
- Colors, times and curves are variables in `styles/base.css`. Movement uses `transform` and
  `opacity`. What opens and closes is wrapped in `Collapse`.

## Window

- One instance runs at a time. The window stays hidden until the page has painted.
- Commands run off the main thread and turn a panic into an error, so the page always gets an
  answer. This needs unwinding: do not set `panic = "abort"`.
