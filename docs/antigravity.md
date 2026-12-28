# Antigravity

What Antigravity keeps on disk, as far as `crates/antigravity` reads it. The format is internal to
Antigravity and changes without notice, so an unknown record is skipped and every field can be
missing unless it is marked as required.

## Homes and files

Antigravity can keep separate app data directories depending on how it is run:

- Standalone installations: `~/.gemini/antigravity`, `~/.gemini/antigravity-cli`,
  `~/.gemini/antigravity-acp`, `~/.gemini/antigravity-ide` and `~/.config/antigravity`.
- Managed profiles created by T3 Code:
  `~/.t3/userdata/providers/antigravity/<hash>/antigravity-acp`.

When `$ANTIGRAVITY_HOME` is set, only that directory is read. `<id>` is a conversation UUID.

| Path | Content | Owned by the session |
| --- | --- | --- |
| `conversations/<id>.db` | Canonical SQLite database of steps and metadata | yes |
| `conversations/<id>.db-wal`, `-shm`, `-journal`, `.meta` | SQLite sidecars and metadata | yes |
| `brain/<id>/` | Per-conversation logs, media, subagent records, artifacts | yes |
| `brain/<id>/.system_generated/logs/transcript_full.jsonl` | Full JSONL transcript | yes |
| `brain/<id>/.system_generated/logs/transcript.jsonl` | Compact JSONL transcript | yes |
| `brain/<id>/.system_generated/steps/<n>/output.txt` | Full output when a step was truncated | yes |
| `brain/<id>/.system_generated/subagents/<child>.json` | Sub agent descriptor | yes |
| `brain/<id>/.system_generated/swarm/members.json` | Swarm worker roster | yes |
| `annotations/<id>.pbtxt` | User-edited title and archived state | yes |
| `conversation_summaries.db` (`-wal`, `-shm`) | Shared index of titles, status and hierarchy | no |
| `daemon/*.json` | Running language server process descriptors | no |
| `media_cas/`, `settings.json`, `log/`, `cache/` | Shared store and runtime files, left alone | no |

- `conversations/<id>.db` decides which conversations exist.
- For reading a thread, the adapter prefers `transcript_full.jsonl`, then `transcript.jsonl`, then
  the `steps` table in `conversations/<id>.db`.
- Titles come from `annotations/<id>.pbtxt` (`title:"..."`, supporting protobuf text octal UTF-8
  escapes), falling back to `conversation_summaries.db`. `archived: true` in the annotation sets
  `Source::archived`.
- Normal SQLite reads open databases with `immutable=1` when no write-ahead log is present, so
  reading never creates `-shm` files in the harness home. When a `-wal` file is non-empty, `.db`
  and `-wal` are copied together into a temporary directory (verifying both files remain unchanged
  across the copy) and opened there.
- A thread's `(bytes, modified)` stamp combines the active thread file with `conversations/<id>.db`
  and `conversations/<id>.db-wal`, so WAL writes and checkpoints refresh both the index and open
  threads.
- For `antigravity-cli` homes, `resume_command` returns `agy --conversation <id>`.

## Live detection and databases

Antigravity does not hold exclusive OS file locks on conversation databases while a turn is
running. Live detection instead checks:

1. Every `daemon/*.json` file for a live process `pid`. If none are alive, no session is live.
2. When a daemon is alive, `conversation_summaries.db` (copied with any non-empty `-wal` into a
   temporary directory so uncommitted rows are visible without writing to the home). Any row whose
   `not_fully_idle` is non-zero or whose `status` is neither empty nor `CASCADE_RUN_STATUS_IDLE`
   marks the session and its ancestor chain—through both summary parent pointers and the
   session-owned subagent/swarm graph—as live.

A missing or unreadable daemon file or summary database, missing `status` / `not_fully_idle`
columns, or undecodable `status`, `not_fully_idle`, or `parent_conversation_id` values while a
daemon is alive fail closed as an error. While any session in that home is active, an unreadable
or malformed subagent descriptor or swarm roster, or a corrupt or oversized (> 64 MiB with a
non-empty WAL) conversation database in the same home also fails closed and blocks discards until
the home is idle or readable again.

Moving a session to the trash leaves `conversation_summaries.db` alone. Because the CLI's cleanup
command targets its fixed default directory rather than an arbitrary profile home, `traces()`
reports `Traces::OutOfReach` when `conversation_summaries.db` exists and `Traces::None` otherwise.

## Sub agents and swarms

A pack unpacked into an empty home has no `conversation_summaries.db`. To keep discovery and
`footprint` identical inside packs, parent-child links are derived from session-owned files only:

- `brain/<parent>/.system_generated/subagents/<child>.json` (`conversationId`,
  `subagentDescriptor.role`).
- `brain/<parent>/.system_generated/swarm/members.json` (`members.<name>.conversation_id`, `role`).
- `conversations/<parent>.db` `steps` rows with `step_type = 127` (`STEP_INVOKE_SUBAGENT`,
  protobuf field `143`: specs in `9`, spawned ids in `10`).
- `conversations/<child>.db` `gen_metadata` key-value entry `root_cascade_id` when it differs from
  `cascade_id`.

Ancestors are resolved with cycle protection. An orphan whose parent is missing stands alone.

## Transcripts

One JSON object per line in `transcript_full.jsonl` and `transcript.jsonl`:

```jsonc
{
  "step_index": 0,
  "type": "USER_INPUT",               // PLANNER_RESPONSE, GENERIC, SYSTEM_MESSAGE, CHECKPOINT, ERROR_MESSAGE
  "status": "DONE",                   // RUNNING, ERROR, CANCELED
  "created_at": "2026-05-01T10:00:00Z",
  "model": "gemini-4-neon-xhigh",
  "thinking": "<text>",
  "content": "<text>",
  "error": "<text>",
  "exit_code": 0,
  "input_tokens": 0,
  "cache_read_tokens": 0,
  "output_tokens": 0,
  "tool_calls": [{ "name": "run_command", "args": { } }],
  "media": [{ "uri": "file:///.../brain/<id>/...", "mime_type": "image/png" }]
}
```

- `transcript_full.jsonl` stores typed JSON values in `tool_calls[].args`. Compact
  `transcript.jsonl` encodes each argument value as a JSON string.
- `USER_INPUT` strips injected envelopes (`<ADDITIONAL_METADATA>`, `<USER_SETTINGS_CHANGE>`,
  `<SYSTEM_REMINDER>`, `<t3_code_instructions>`, `<t3_context>`, `<runtime_info>`,
  `<workspace_folders>`, `<ide_…>`, `<fork-boilerplate>`) and unwraps `<USER_REQUEST>` /
  `<user_request>`.
- `SYSTEM_MESSAGE` extracts `<SYSTEM_MESSAGE>` blocks. Inside a sub agent thread, non-task
  messages from another agent become `Body::Prompt` (`Author::Agent`); background task
  notifications become `NoticeKind::Background`.
- Tool calls inside a `PLANNER_RESPONSE` pair in order with subsequent tool-result steps until the
  next turn boundary, preserving interleaved `CHECKPOINT` steps and non-prompt `SYSTEM_MESSAGE`
  notices.
- `Created At:` and `Completed At:` headers on `GENERIC` outputs are stripped and used for tool
  duration. When a step output mentions `output.txt` or `truncated` and
  `brain/<id>/.system_generated/steps/<step_index>/output.txt` exists, detail blocks include it as
  `Block::File`.
- Image URIs are resolved strictly inside `brain/<id>/`, ignoring the host prefix so packs work
  across machines, and refusing traversal and symbolic links.
- MCP tool names (`mcp_<server>_<tool>` and `call_mcp_tool`) are normalized to
  `mcp__<server>__<tool>`.

## SQLite metadata and usage

`conversations/<id>.db` holds protobuf blobs in three tables:

| Table | Fields read |
| --- | --- |
| `trajectory_metadata_blob` | Workspace `file://` URI (field `1.1`, fallback `7`) -> `Head::cwd`; start timestamp (field `2`) -> `Head::started_at` |
| `gen_metadata` | Inner message `1`: usage `4`, retries `17`, model name `19`/`21`, model id `3`, key-value map `20` (`cascade_id`, `root_cascade_id`, `trajectory_source`) |
| `steps` | `idx`, `step_type` (`14`, `15`, `17`, `23`, `101`, `127`, `132`), `status` (`1` pending, `3` done, `5` running, `6` canceled, `7` error), `metadata` (timestamp `1`, usage `9`, model `24`, retries `28`), `step_payload` (planner thinking duration `20.11`, fallback content and tool calls) |

- Usage protobuf counts (`input = 2`, `output = 3`, `cache_write = 4`, `cache_read = 5`,
  `reasoning = 9`, `text_out = 10`) have non-overlapping input buckets and `output` includes
  `reasoning`. Requests appearing in both `steps.metadata` and `gen_metadata` are deduplicated by
  response id (`11`, `12`, `7`).
- In `steps.metadata`, model submessage `24` can be absent; when it is, the model id comes from
  usage field `1`, while top-level fields `8` and `12` hold a timestamp and a step UUID rather than
  model names.
- Steps written to JSONL before SQLite checkpoints them fall back to the JSONL token fields.
- Model effort and routing suffixes (`-xhigh`, `-high`, `-medium`, `-low`, `-r`, etc.) are
  stripped into `Request::model` for price lookup while keeping the full variant name in
  `Head::models`.

## In the model

| Antigravity | `hh-core` |
| --- | --- |
| `conversations/<id>.db` and its `brain/<id>/` | `Source`, with `parent` and `agent` for sub agents and swarm workers |
| `USER_INPUT` and agent `SYSTEM_MESSAGE` | `Body::Prompt` (`Author::User` or `Author::Agent`) |
| `PLANNER_RESPONSE` text and thinking | `Body::Reply`, `Body::Thinking` (duration from `.db`) |
| `PLANNER_RESPONSE.tool_calls` + result step | `Body::Tool` with diffs, saved `output.txt` and child link |
| `CHECKPOINT`, `ERROR_MESSAGE`, canceled turn | `NoticeKind::Compaction`, `Error`, `Interrupted` |
| Task `SYSTEM_MESSAGE`, model change | `NoticeKind::Background`, `Setting` |
| Deduplicated `.db` + uncheckpointed JSONL requests | `Spending` and `Head::usage` |
| `conversations/<id>.*`, `brain/<id>`, `annotations/<id>.pbtxt` | `footprint` |
