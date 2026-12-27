# Claude Code

What Claude Code keeps on disk, as far as `crates/claude` reads it. The format is internal to Claude
Code and changes without notice, so an unknown record is skipped and every field can be missing
unless it is marked as required.

## Files

The home is `$CLAUDE_CONFIG_DIR` or `~/.claude`. `<session>` is a UUID.

| Path | Content | Owned by the session |
| --- | --- | --- |
| `projects/<project>/<session>.jsonl` | Main thread | yes |
| `projects/<project>/<session>/subagents/**/agent-<agent>.jsonl` | Thread of a sub agent | yes |
| `projects/<project>/<session>/subagents/**/agent-<agent>.meta.json` | What the sub agent was started as | yes |
| `projects/<project>/<session>/tool-results/*` | Output that was too long for the thread | yes |
| `projects/<project>/<session>/custom-title.json` | Title set by the user or a host | yes |
| `projects/<project>/agent-<agent>.jsonl` | Thread of a sub agent in the layout of Claude Code 2.0 | yes |
| `file-history/<session>/`, `session-env/<session>/`, `tasks/<session>/` | State of tools | yes |
| `debug/<session>.txt`, `todos/<session>.json`, `todos/<session>-agent-<agent>.json` | Logs and lists | yes |
| `sessions/<pid>.json` | Session that a running process has open | no |
| `history.jsonl` | Prompts of all sessions | no |
| `settings.json` | Settings of the user | no |

- `<project>` is the working directory with separators replaced. It cannot be turned back into a
  path; `cwd` of the records is used instead.
- Agent ids are unique only within their session, so the thread id is `<session>/agent-<agent>`.
- A sub agent in the old layout names its session in `sessionId` of its first record. When that
  session is gone, the thread is listed as a session of its own.
- Copying a project folder leaves two main threads with one id. Such a session is shown, but it is
  not moved.
- Claude Code deletes sessions that were not used for `cleanupPeriodDays` of `settings.json`, 30 by
  default. The time of the file decides.

Side files:

```jsonc
// agent-<agent>.meta.json
{
  "agentType": "<type>",        // Agent.kind
  "description": "<task>",      // Agent.task
  "toolUseId": "<call>"         // the call that started it, while that call has no result
}
// custom-title.json, wins over titles in the thread
{ "customTitle": "<title>" }
// sessions/<pid>.json, may be left behind by a process that was killed
{ "pid": 1234, "sessionId": "<session>" }   // both required
```

A session counts as open when the process with that `pid` exists. A marker that cannot be read is an
error while its process runs, because it may name the session that is about to be moved.

## Records

One JSON object per line, appended while the session runs. The last line can be incomplete.

```jsonc
{
  "type": "user",                     // required: user, assistant, attachment, system, …
  "uuid": "<record>",                 // missing on records for bookkeeping
  "parentUuid": "<record>",           // null at the start of a conversation
  "logicalParentUuid": "<record>",    // used when parentUuid is null, after a compaction
  "timestamp": "2026-01-02T03:04:05.678Z",
  "isSidechain": false,               // true in a main thread: belongs to a sub agent, left out
  "cwd": "<directory>",               // the first one is the project of the thread
  "gitBranch": "<branch>",            // the last one counts
  "version": "2.1.0",                 // the last one counts
  "entrypoint": "cli",                // the first one counts
  "message": { }
}
```

### Input

```jsonc
{
  "type": "user",
  "message": {
    "content": "<text>"               // or a list of the parts below
  },
  "isMeta": false,                    // true: added by Claude Code
  "isCompactSummary": false,          // true: the summary that replaced earlier context
  "origin": { "kind": "<author>" },   // missing or "human" for the user
  "sourceToolUseID": "<call>"         // text that belongs to a call, such as a skill
}
```

```jsonc
{ "type": "text", "text": "<text>" }
{ "type": "image", "source": { "media_type": "image/png", "data": "<base64>" } }
{
  "type": "tool_result",
  "tool_use_id": "<call>",
  "content": "<text>",                // or a list of text and image parts
  "is_error": false
}
```

- `isMeta` input is not shown. The exceptions have the origin `coordinator` or
  `task-notification`.
- What was typed is separated from what was wrapped around it (`prompt.rs`): `<system-reminder>`,
  `<ide_…>`, `<t3_context>` and `<fork-boilerplate>` are removed, together with lines that repeat
  where an attached image was saved.
- Some texts are events and not prompts: `<command-name>`, `<bash-input>`,
  `<local-command-stdout>`, `<task-notification>`, and `[Request interrupted by user`.
- A prompt sent while a turn runs is an `attachment` record with
  `"attachment": { "type": "queued_command", "prompt": "<text or parts>" }`.

### Answers

```jsonc
{
  "type": "assistant",
  "message": {
    "id": "<message>",
    "model": "<model>",               // starts with "<" when no model was involved
    "content": [
      { "type": "text", "text": "<markdown>" },
      { "type": "thinking", "thinking": "<text>" },   // empty when it is encrypted
      { "type": "tool_use", "id": "<call>", "name": "Bash", "input": { } }
    ],
    "usage": {
      "input_tokens": 0,
      "cache_read_input_tokens": 0,
      "cache_creation_input_tokens": 0,
      "cache_creation": { "ephemeral_1h_input_tokens": 0 },   // part of the count above
      "output_tokens": 0,
      "output_tokens_details": { "thinking_tokens": 0 },
      "speed": "standard"             // or "fast", which has other prices
    }
  },
  "thinkingDurationMs": 0,
  "isApiErrorMessage": false          // true: the turn failed with this text
}
```

- The parts of one message are separate records with the same `message.id`, and each repeats the
  usage. The last one counts.
- The three input counts do not overlap.
- Requests for titles, web searches and the like are not in the file, so the tokens are a little less
  than what was used.

### Results of calls

A result is a `user` record with a `tool_result` part. What the tool returned in structured form is
next to the message:

```jsonc
{
  "type": "user",
  "message": { "content": [{ "type": "tool_result", "tool_use_id": "<call>" }] },
  "toolDenialKind": "<reason>",       // the call was denied
  "toolUseResult": {                  // a plain string on an error
    "structuredPatch": [              // edits: hunks with line numbers of the file
      { "oldStart": 1, "newStart": 1, "lines": [" a", "-b", "+c"] }
    ],
    "bashEditDiff": {                 // files that a shell command changed
      "files": [{ "filePath": "<path>", "hunks": [] }]
    },
    "agentId": "<agent>",             // sub agent that was started
    "resumedAgentId": "<agent>",      // or continued
    "pin": { "id": "<agent>" },       // or addressed by a message
    "persistedOutputPath": "<path>",  // the output is in this file
    "stdout": "<start of the output>"
  }
}
```

- Without a recorded patch the lines of an edit are counted from its input.
- Only edits that succeeded count as changes.
- `persistedOutputPath` is absolute and can come from another home. Only its part inside the folder
  of the session is used.
- A result can come long after later messages, for example from a background task.

### System records and titles

```jsonc
{ "type": "system", "subtype": "compact_boundary",
  "compactMetadata": { "preTokens": 0, "postTokens": 0 } }
{ "type": "system", "subtype": "local_command", "content": "<command-name>/model</command-name>" }
{ "type": "system", "subtype": "api_error", "error": { "formatted": "<text>", "message": "<text>" } }
{ "type": "custom-title", "customTitle": "<title>" }
{ "type": "ai-title", "aiTitle": "<title>" }        // ignored after a custom title
```

- Retries of a failed request with the same text become one event with a count.
- `api-request`, `call-started`, `queue-operation`, `last-prompt`, `session-owner`, `atis-latch`,
  `file-history…` and `cost-state` are recognized by the first bytes of the line and never parsed. They
  make up more than a third of a typical file.
- `cost-state` has the costs that Claude Code counted. Many sessions have none, because it is written
  only when Claude Code ends in order.

## Session forks

Messages copied into a branch can carry their origin alongside the new session ID.

```jsonc
{ "type": "user", "sessionId": "<branch>", "uuid": "<record>",
  "forkedFrom": { "sessionId": "<source session>", "messageUuid": "<source record>" } }
```

The first valid `forkedFrom.sessionId` in the main conversation gives `Head::forked_from`.
Sidechains, sub agents and self references are excluded. The branch has its own copy of the
messages, so `Source::base` stays empty. Shared message IDs alone cannot establish a direction.

## Rewinds

`parentUuid` makes a tree. Rewinding or editing an earlier prompt attaches the new one to an older
record and leaves the old branch in the file.

Most forks in the tree are not rewinds: parallel calls and bookkeeping records fork it too. A branch
counts as left when a later sibling is a prompt, and when the branch has a prompt itself. A parent
that is not in the file says nothing about its children.

## In the model

| Claude Code | `hh-core` |
| --- | --- |
| Main thread, agent thread | `Source`, with `parent` and `agent` for an agent |
| `user` text and images, queued command | `Body::Prompt`; the author is an agent inside of an agent thread |
| `text` | `Body::Reply` |
| `thinking` with text | `Body::Thinking` |
| `tool_use` with its `tool_result` | `Body::Tool`; `child` is the agent of the result |
| `compact_boundary` and the summary after it | `NoticeKind::Compaction` |
| Slash command or `!` command, with its output | `NoticeKind::Command` |
| `<task-notification>` | `NoticeKind::Background` |
| `[Request interrupted by user` | `NoticeKind::Interrupted` |
| `api_error`, `isApiErrorMessage` | `NoticeKind::Error` |
| `model` differs from the one before | `NoticeKind::Setting` |
| Branch that was left | `Item::superseded` |
| `usage` of every message, with `model` and `speed` | `Spending` |
| Main thread and its files in the table above | `footprint` |
