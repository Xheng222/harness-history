# Codex

What Codex keeps on disk, as far as `crates/codex` reads it. A session has a main thread and
any sub agents it started. A rollout is a log of one thread. A thread can have several rollouts.

## Files

The home is `$CODEX_HOME` or `~/.codex`. Both thread ids and rollout ids are usually UUIDs.

| Path | Content | Owned by the session |
| --- | --- | --- |
| `sessions/**/rollout-<name>.jsonl` | Thread or part of one | yes |
| `archived_sessions/**/rollout-<name>.jsonl` | Filed away by Codex | yes |
| `rollout-<name>.jsonl.zst` in either tree | Same records, compressed with Zstandard | yes |
| `generated_images/<thread>/` | Images saved by Codex | yes |
| `session_index.jsonl` | Thread names | no |
| `state_<n>.sqlite` | Thread names, titles and current rollout paths | no |
| `thread-writer-locks/<thread>.lock` | Writer of a thread | no |
| `history.jsonl`, `config.toml` | Shared prompts and settings, left alone | no |

- `<name>` is `<timestamp>-<thread>` or `<timestamp>-<thread>_<rollout>`. The timestamp takes
  19 characters. The header gives the thread id, with the file name as fallback. Without a suffix
  the rollout id is the thread id. `discovery.rs` reads up to 2 MiB of the header. It follows a
  link at `sessions` or `archived_sessions` and skips links below them.
- Rollouts on disk decide which threads exist. A missing tree is empty. Failure to list its root
  stops discovery. Unreadable entries below it are skipped.
- Discovery reads the state database with the highest number using `immutable=1` to avoid creating
  shared memory for the write-ahead log. Titles still in that log can be missing.
- For each `threads.id` prefer `name`, then the last valid index entry, then `title` if it differs
  from `first_user_message`, then the title in the rollout.

```jsonc
{ "id": "<thread>", "thread_name": "<title>" }  // session_index.jsonl, blank clears the name
```

A writer's exclusive lock on any thread makes its whole session live. `live` tries a shared
lock, skips `.coordination.lock` and caches roots. It reads headers for new writers as needed.

## Databases and deletion

Moving a session to the trash leaves these databases alone. Codex can still list it. On restore
the name, pin, section, agent relationships and indexed history are still there.

| Database | Records of a session |
| --- | --- |
| `state_5.sqlite` | `threads`, spawn edges, tools, attachments, read receipts, reviews and model ids |
| `thread_history_1.sqlite` | Turns, items, realtime items and projection offsets, keyed by rollout id |
| `logs_2.sqlite` | Diagnostic logs tagged with a thread id |
| `goals_1.sqlite` | Goals and deferred continuations |
| `queue_1.sqlite` | Queued input and queue revisions |
| `memories_*.sqlite` | Extracted memories, rollout summaries and jobs |
| `agent_message_board_1.sqlite` | Channels, posts and subscriptions owned by a main thread |
| `message_board_guardian_1.sqlite` | Evidence boards for Guardian reviews |

For permanent deletion, `erase.rs` starts one `codex app-server` per batch. `CODEX_HOME` is a
temporary folder holding one session at a time. Codex can match similar file names, and needs
all segments to find their history. The private `config.toml` points `sqlite_home` and `log_dir`
at the original home.

- Without a state database only the pack goes. If Codex is unavailable or `sqlite_home`,
  `log_dir` or `CODEX_SQLITE_HOME` points elsewhere, only the pack goes and the app reports that
  records may remain. Expired packs are removed without a report.
- A different newest state database, unfinished backfill or failed integrity check stops deletion.
  Before startup the adapter checks an in-memory snapshot from a read-only connection, including
  committed changes in the write-ahead log. The bundled SQLite skips `CHECK` constraints when
  it opens a database read only.
- A writer, a spawned or attached child outside the session, a segment id belonging to another
  thread in the catalog or a rollout that has returned stops deletion.
- Codex handles one `thread/delete` per connected subtree. With missing edges, delete readers
  before the threads they read. Check that the thread rows are gone before dropping the pack.
  A failure keeps the pack. Codex can already have changed some databases.
- Codex clears agent boards and keeps their ids in `deleted_boards`. Guardian boards remain
  when Guardian V3 is disabled, the default in the private home.
- The original `session_index.jsonl`, prompt history, snapshots, shared memories and desktop
  settings remain. Codex can keep queue revisions and logs without a thread id. Deleting a memory
  already used for consolidation can queue a new consolidation.

## Records

One JSON object per line. `records.rs` skips unknown records and incomplete JSON. The outer `type`
selects the format of `payload`. Timestamps use RFC 3339. `ordinal` is the position in the history.

```jsonc
{ "id": "<thread>", "cwd": "<directory>" }  // early header, no type or payload
{ "type": "session_meta", "timestamp": "<time>", "ordinal": 0, "payload": {
  "id": "<thread>", "session_id": "<root thread>",
  "timestamp": "<start>",            // falls back to the outer timestamp
  "cwd": "<directory>", "git": { "branch": "<branch>" },
  "cli_version": "<version>", "title": "<title>",
  "source": "cli",                   // or a host name or the sub agent object below
  "originator": "<client>"           // fallback for a source object
} }
{ "type": "turn_context", "payload": { "model": "<model>" } }
{ "type": "event_msg", "payload": { "type": "model_changed", "to_model": "<model>" } }
{ "type": "event_msg", "payload": { "type": "model_reroute", "model": "<model>" } }
```

Early files omit `ordinal` or store response items directly. Metadata for another id is skipped.
Later segments can update `cli_version`. Models appear in order of first use. Both change events
take `to_model` or `model`. The reader skips `world_state`, `inter_agent_communication_metadata`,
`thread_goal_updated`, `configuration_update` and `additional_tools`.

### Input and answers

A `response_item` is input to or output from the model. An `event_msg` can give a second view for
the client. The `item` of `item_completed` is called a projected item.

```jsonc
{ "type": "response_item", "payload": { "type": "message", "role": "user", "content": [
  { "type": "input_text", "text": "<prompt>" },
  { "type": "input_image", "image_url": "data:image/png;base64,<bytes>" }
] } }
{ "type": "event_msg", "payload": {
  "type": "item_completed", "started_at_ms": 1000, "completed_at_ms": 1200,
  "item": { "type": "UserMessage", "content": [{ "type": "text", "text": "<prompt>" }] }
} }
// Other response_item payloads
{ "type": "message", "role": "assistant", "phase": "commentary",  // or final_answer
  "content": [{ "type": "output_text", "text": "<markdown>" }] }
{ "type": "reasoning", "summary": [{ "type": "summary_text", "text": "<summary>" }],
  "encrypted_content": "<ciphertext>" }  // only readable summaries are shown
// Other projected items
{ "type": "AgentMessage", "content": [{ "type": "Text", "text": "<markdown>" }] }
{ "type": "Reasoning", "summary_text": ["<summary>"] }  // time from item_completed
// Older event_msg payloads
{ "type": "user_message", "message": "<prompt>", "images": ["data:image/png;base64,<bytes>"] }
{ "type": "agent_message", "message": "<markdown>" }
{ "type": "agent_reasoning", "text": "<summary>" }
```

- Skip developer messages and AGENTS.md. Strip paired leading tags with optional attributes.
  These include `environment_context`, `permissions instructions`, `INSTRUCTIONS`, `ide_context`,
  `recommended_plugins`, `external_codex_apps_open_page`, `in-app-browser-context`, `turn_aborted`,
  `codex_internal_context`, `user_instructions`, `subagent_notification`, `image` and `skill`.
- `## My request for Codex:` ends an IDE header. `<send_user_message_question_reply>` wraps input.
- Text parts join with line breaks. Prompts can have images alone. Both reply phases stay in order.

### Calls and results

In `response_item` payloads `call_id` pairs calls with results. Either can fall back to `id`.
`tools.rs` reads `arguments`, `input` or `action` in order, decoding JSON strings where possible.

```jsonc
{ "type": "function_call", "name": "exec_command", "call_id": "<call>",
  "arguments": "{\"cmd\":\"<command>\",\"workdir\":\"<directory>\"}" }
{ "type": "function_call_output", "call_id": "<call>", "is_error": false,
  "output": { "output": "<text>", "metadata": { "exit_code": 0, "duration_seconds": 1 } } }
{ "type": "local_shell_call", "id": "<call>", "action": { "command": ["sh", "-c", "<cmd>"] } }
{ "type": "local_shell_call_output", "id": "<call>", "output": "Exit code: 1\nOutput:\n<text>" }
{ "type": "tool_search_call", "call_id": "<call>", "arguments": { "query": "<query>" } }
{ "type": "tool_search_output", "call_id": "<call>", "tools": [] }
{ "type": "web_search_call", "id": "<call>", "action": { "queries": ["<query>"] } }
{ "type": "image_generation_call", "id": "<call>", "status": "completed",
  "revised_prompt": "<prompt>", "result": "<base64>" }
```

- `kind` in `tools.rs` maps `name` and `namespace` to a tool kind. The prefix `mcp__` marks MCP.
  Unknown tools use `Other`. `shell`, `shell_command` and `unified_exec` take a string or list in
  `cmd` or `command`. With `description`, `justification` or `title` the command is the subtitle.
  `write_stdin` sends `chars` or waits for a process by `session_id`.
- `output` can be text, JSON or a list of parts. `output.rs` reads `exit_code`, `duration_seconds`
  or `wall_time_seconds` in `metadata` or the object itself. It checks `error`, `isError`, failure
  and denial prefixes and lines before `Output:`. Call and result times give a fallback duration.
- `update_plan` prefers `plan[].step` with `status: "in_progress"`. `request_user_input` uses
  `question`, `title` or `header` in `questions[0]`. Other hints include `explanation`, `task_name`,
  `path`, `file_path`, `message`, `task`, `prompt`, `code`, `reason`, `text` and `cell_id`.
- Web titles use `query`, `url`, `q`, the first of `queries` or a `q`, `url`, `ref_id` or `pattern`
  in the first entry of `search_query`, `image_query`, `open`, `find` or `click`.

### Projected calls

An older `event_msg` payload comes first, then projected items with older names in comments.

```jsonc
{ "type": "exec_command_end", "call_id": "<call>", "command": ["<cmd>"], "exit_code": 0 }
{ "type": "CommandExecution", "id": "<call>",
  "command": ["<shell>", "-c", "<command>"], "cwd": "<directory>",
  "parsed_cmd": [{ "type": "search", "query": "<query>", "path": "<path>" }],
  "status": "completed", "exit_code": 0, "duration": { "secs": 0, "nanos": 1000000 },
  "aggregated_output": "<text>", "stdout": "<text>", "stderr": "<text>" }
{ "type": "McpToolCall", "id": "<call>",          // mcp_tool_call_end
  "server": "<server>", "tool": "<tool>", "arguments": {},  // or under invocation
  "result": { "content": [{ "type": "text", "text": "<text>" }],
              "structuredContent": {}, "isError": false }, "error": null }
{ "type": "Plan", "id": "<call>", "text": "<markdown>" }
{ "type": "WebSearch", "id": "<call>", "query": "<query>", "action": { "url": "<url>" },
  "results": [{ "title": "<title>", "snippet": "<text>" }] }  // web_search_end
{ "type": "Extension", "kind": "web.search", "id": "<call>", "action": {}, "results": [] }
{ "type": "ImageView", "id": "<call>", "path": "<path>" }  // view_image_tool_call
{ "type": "Extension", "kind": "image_gen.generation", "id": "<call>",
  "revisedPrompt": "<prompt>", "result": "<base64>", "savedPath": "<path>", "failure": null }
```

- A single `parsed_cmd` entry can identify `read` or `list_files` by path, or `search` by `query`
  or `pattern`. Detail uses `aggregated_output` or the two streams. It hides zero exit codes
  and unchanged `cwd` or `workdir`. Windows ignores case and slash direction.
- `duration_ms`, `durationMs` or `duration` wins over the times on `item_completed`. Completions
  default to success. A failed `status`, nonzero exit, `success: false` or `result.isError`
  signals an error. `declined`, `denied` and `rejected` mean denial.
- `detail.rs` reads data URLs in `content`, `images`, `output` and `result.content`, directly or
  under `image_url` or `url`. MCP also uses `mimeType` and `data`. Generated images can be raw
  JPEG, WebP or PNG in base64. Saved paths are shown as text.

### Code mode and patches

```jsonc
// response_item payloads
{ "type": "custom_tool_call", "call_id": "<call>", "name": "exec",
  "input": "await tools.exec_command({cmd: '<command>'})" }
{ "type": "custom_tool_call_output", "call_id": "<call>",
  "output": [{ "type": "input_text", "text": "<result>" }] }
{ "type": "custom_tool_call", "call_id": "<call>", "name": "apply_patch",
  "input": "*** Begin Patch\n*** Update File: <path>\n@@\n-<old>\n+<new>\n*** End Patch" }
// Projected item, or patch_apply_end in an older event
{ "type": "FileChange", "id": "<call>", "status": "completed", "changes": {
  "<path>": { "type": "update", "unified_diff": "@@ -1 +1 @@\n-<old>\n+<new>", "move_path": null },
  "<other>": { "type": "add", "content": "<text>" }  // delete also carries content
} }
```

- When a tool completes under its own id inside `exec`, `code_mode`, `exec_js` or `wait`, it
  replaces the wrapper. Image views use images in result order. Given only a script (`input`,
  `code` or `script`), `tools.rs` looks for the first `tools.` call and a literal argument.
- `apply_patch` can take a string or an object with `patch` or `input`. `patch.rs` also reads
  `Add File`, `Delete File` and `Move to`. Only successful edits count `+` and `-` lines in a delta.

### Compaction and usage

```jsonc
{ "type": "compacted", "payload": { "message": "<summary>",
  "replacement_history": [{ "type": "message", "role": "user", "content": "<summary>" }] } }
{ "type": "event_msg", "payload": { "type": "context_compacted" } }
{ "type": "event_msg", "payload": { "type": "thread_settings_applied",
  "thread_settings": { "service_tier": "priority" } } }
{ "type": "token_usage_record", "payload": {
  "thread_id": "<thread>",  // ignore counters for a different thread
  "model": "<model>",       // optional, for this request only
  "thread_token_usage": { "input_tokens": 100, "cached_input_tokens": 30,  // input required
    "cache_write_input_tokens": 10, "output_tokens": 20, "reasoning_output_tokens": 5 },
  "usage": { "input_tokens": 10, "output_tokens": 4 }  // same fields, last request only
} }
{ "type": "event_msg", "payload": { "type": "token_count", "info": {
  "total_token_usage": { "input_tokens": 100, "output_tokens": 20 },
  "last_token_usage": { "input_tokens": 10, "output_tokens": 4 } } } }
```

If `message` is blank, only a final user message in `replacement_history` gives a readable summary.

- Each segment uses `thread_token_usage` when present, otherwise `total_token_usage`. Keep earlier
  `token_count` events if the thread counter starts at their last total. For forks and linked
  segments, subtract inherited usage (first total minus first request) once, when known.
- Count increases in the running total. Repeated totals add nothing. A drop starts a new count
  from zero and keeps the usage before the drop. Cache reads and writes come out of input.
  Output includes reasoning.
- `usage` and `last_token_usage` give the last request. If the increase is larger, the excess
  has unknown model and prompt lengths. Without a last request, the increase counts as one request.
- The model falls back to the current `turn_context` or model change, then the empty string.
  Each `thread_settings_applied` snapshot sets the tier for subsequent requests. `priority` and
  `fast` select fast mode. A missing, null or `default` tier selects normal speed. Other tiers
  leave the model empty for pricing.

## Segments, reverts and forks

```jsonc
{ "type": "session_meta", "ordinal": 8, "payload": {
  "id": "<thread>", "forked_from_id": "<source thread>", "forked_from_ordinal_exclusive": 8,
  "history_base": { "thread_id": "<rollout>", "end_byte_offset": 4096 } } }
```

- Select the last segment by the file name in `threads.rollout_path`, ignoring `.zst`. On a tie
  or no match, prefer a link, then the greatest rollout id, then plain JSONL. Its directory
  decides `Source::archived`.
- A revert starts a new rollout. Follow `history_base.thread_id` by **rollout id** until a link
  repeats, leaves the thread or goes missing. Read oldest first. Items at or after
  `end_byte_offset` in the earlier segment are superseded. An external owner becomes `Source::base`.
- For a main thread, `forked_from_id` names the **thread** it forked from. Discovery takes
  `Head::forked_from` from the oldest linked segment, falling back to the latest. It keeps
  the id even when the fork copied its history or the original is missing. Self references and
  sub agent links are excluded. Only `Source::base` makes another session's files necessary.
- A fork or sub agent can start with a copy of earlier records. Keep the header. Skip ordinals
  below its `subagent_history_start_ordinal` or `forked_from_ordinal_exclusive`, in that order.
  Without ordinals count lines in the first segment.

## Sub agents and their messages

```jsonc
// session_meta payload
{ "id": "<child>", "session_id": "<root>", "parent_thread_id": "<parent>",
  "agent_path": "/root/<task>", "agent_role": "<role>", "agent_nickname": "<name>",
  "subagent_history_start_ordinal": 8,
  "source": { "subagent": { "thread_spawn": { "parent_thread_id": "<parent>" } } } }
// Projected items
{ "type": "SubAgentActivity", "id": "<call>", "kind": "started",
  "agent_thread_id": "<child>", "agent_path": "/root/<task>" }
{ "type": "CollabAgentToolCall", "id": "<call>", "receiver_thread_ids": ["<child>"] }
// response_item payload
{ "type": "agent_message", "author": "/root", "recipient": "/root/<task>",
  "content": [{ "type": "input_text", "text": "Message Type: NEW_TASK\nPayload:\n<text>" }] }
```

- `source.subagent` marks prompts as agent input. It or `parent_thread_id` marks an agent thread.
  Try the outer parent id, then `thread_spawn.parent_thread_id`, `forked_from_id` and `session_id`.
  The last reachable ancestor is the root. An orphan stands alone.
- Role, path and nickname can also be in `thread_spawn`. Role falls back to the subagent string
  or its `other` field. The last path component or nickname names the task.
- Activity except `completed` links a child and registers its path and short name. A collaboration
  call uses its first receiver. `collab_agent_spawn_end`, `collab_agent_interaction_end`,
  `collab_waiting_end` and `collab_close_end` use `call_id` with `new_thread_id`,
  `receiver_thread_id` or the first key of `statuses`.
- Calls such as `wait_agent` can use `agent_id`, `thread_id`, `id`, `target` or the first of `ids`
  or `targets`. Results can give `agent_id`, `thread_id` or a single key in `status`.
- `Payload:` introduces agent input. `FINAL_ANSWER` gives a background notice. For an empty body,
  `mail.rs` pairs `spawn_agent`, `followup_task` or `send_message` with the sender's activity by id.
  It restores `message` arguments in order if counts agree by sender, recipient and kind (task or
  message). Otherwise it reports an encrypted message.

## Rollbacks

```jsonc
{ "type": "event_msg", "payload": { "type": "thread_rolled_back", "num_turns": 1 } }
{ "type": "event_msg", "payload": { "type": "turn_aborted", "reason": "<reason>" } }
{ "type": "event_msg", "payload": { "type": "error", "message": "<text>" } }
```

`task_started` and `task_complete` (also `turn_started` and `turn_complete`) delimit a turn.
Completion `error` or `error.message` gives a one-line notice unless already shown in that turn.
Prompts mark turn starts or their own position outside a turn. Rollback removes the last
`num_turns` starts and marks items from the earliest removed start as superseded.

## Duplicates

- `timeline.rs` merges adjacent prompts, replies or summaries of the same kind across formats.
  Projected items win over responses, then older events. Text can differ. Repeated prompts in
  one format and messages between agents stay separate. A replacement prompt can inherit images.
- Completions match by id or stand alone. A web call without an id pairs once with an adjacent
  projection of the same `action`. Unmatched results are skipped.
- Adjacent compaction notices merge if either lacks a readable summary.

## Offsets of compressed files

`rollout.rs` stores the segment index in the high 16 bits of `Span.offset`. The low 48 count
uncompressed JSONL bytes. `len` excludes the line break. Each worker keeps a decoder and nearby
bytes. It opens the file only for refills and restarts for reads before the cached range.

## In the model

| Codex | `hh-core` |
| --- | --- |
| Rollouts of one thread | `Source`, with `parent` and `agent` for a sub agent |
| Metadata and counters | `Head` and `Usage` |
| Requests by model, service tier and prompt length | `Spending` |
| User input or a task from an agent | `Body::Prompt` with `Author::User` or `Author::Agent` |
| Assistant message, readable summary | `Body::Reply`, `Body::Thinking` |
| Call with its completion and result | `Body::Tool` with `ToolCall::child` for an agent target |
| Patch and embedded image | `Block::Diff` and `Block::Image` with a `BlobRef` |
| Compaction, interruption, error | `NoticeKind::Compaction`, `Interrupted`, `Error` |
| Model change, agent report | `NoticeKind::Setting`, `Background` |
| Turn left by a revert or rollback | `Item::superseded` |
| All rollouts and generated images of every thread in the session | `footprint` |
