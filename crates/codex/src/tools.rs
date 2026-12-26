use hh_core::ToolCall;
use hh_core::ToolKind;
use hh_core::ToolStatus;
use hh_core::text::SEARCH_LIMIT;
use hh_core::text::clip;
use hh_core::text::one_line;
use serde::Deserialize;
use serde_json::Value;

use crate::patch;

pub(crate) fn string<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field].as_str().unwrap_or_default()
}

pub(crate) fn first<'a>(value: &'a Value, fields: &[&str]) -> Option<&'a str> {
    fields
        .iter()
        .map(|key| string(value, key))
        .find(|s| !s.is_empty())
}

pub(crate) fn arguments(v: &Value) -> Value {
    let args = [&v["arguments"], &v["input"], &v["action"]]
        .into_iter()
        .find(|x| !x.is_null())
        .unwrap_or(&Value::Null);
    args.as_str()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_else(|| args.clone())
}

pub(crate) fn command(value: &Value) -> String {
    if let Some(parts) = value.as_array() {
        let args: Vec<_> = parts.iter().filter_map(Value::as_str).collect();
        if let [.., flag, script] = args.as_slice()
            && ["-command", "-c", "-lc", "/c"]
                .iter()
                .any(|f| flag.eq_ignore_ascii_case(f))
        {
            return script.to_string();
        }
        args.join(" ")
    } else {
        value.as_str().unwrap_or_default().to_owned()
    }
}

fn shell(args: &Value) -> String {
    if let Some(cmd) = args.get("cmd").or_else(|| args.get("command")) {
        return command(cmd);
    }
    if let Some(input) = args["chars"].as_str().filter(|s| !s.is_empty()) {
        return format!("Send {}", one_line(input, 100));
    }
    if let Some(id) = args.get("session_id") {
        return format!("Wait for process {id}");
    }
    String::new()
}

pub(crate) fn kind(name: &str, namespace: &str) -> ToolKind {
    use ToolKind::*;
    match name {
        "shell" | "shell_command" | "exec_command" | "local_shell_call" | "unified_exec"
        | "write_stdin" => Shell,
        "apply_patch" | "write_file" | "append_to_file" | "edit_file" => Edit,
        "read_file" | "read_item" => Read,
        "search_contents"
        | "list_files_by_prefix"
        | "list_items"
        | "list_dir"
        | "grep_files"
        | "tool_search_call" => Search,
        "web_search_call" | "web_search" | "web__run" => Web,
        "spawn_agent" | "delegate_task" => Agent,
        "update_plan" | "plan" => Plan,
        "request_user_input" | "request_user_input_async" | "ask_user" => Question,
        "view_image" | "image_generation_call" | "image_gen__imagegen" => Image,
        "skill" | "load_skill" => Skill,
        _ if namespace == "web" => Web,
        _ if namespace.starts_with("mcp") || name.starts_with("mcp__") => Mcp,
        _ => Other,
    }
}

pub(crate) fn agent_action(name: &str) -> bool {
    matches!(
        name.rsplit('.').next().unwrap_or(name),
        "spawn_agent"
            | "delegate_task"
            | "wait_agent"
            | "close_agent"
            | "send_input"
            | "resume_agent"
            | "send_message"
            | "interrupt_agent"
            | "followup_task"
            | "list_agents"
    )
}

fn question(args: &Value) -> Option<&str> {
    first(&args["questions"][0], &["question", "title", "header"])
}

fn query(args: &Value) -> Option<&str> {
    first(args, &["query", "url", "q"])
        .or_else(|| args["queries"][0].as_str())
        .or_else(|| {
            ["search_query", "image_query", "open", "find", "click"]
                .iter()
                .find_map(|field| first(&args[field][0], &["q", "url", "ref_id", "pattern"]))
        })
}

fn plan(args: &Value) -> Option<&str> {
    let rows = args["plan"].as_array()?;
    let row = rows
        .iter()
        .find(|row| row["status"] == "in_progress")
        .or_else(|| rows.first())?;
    first(row, &["step"])
}

fn title(args: &Value, name: &str) -> String {
    let hint = first(
        args,
        &[
            "description",
            "title",
            "explanation",
            "task_name",
            "target",
            "path",
            "file_path",
            "name",
        ],
    )
    .or_else(|| question(args))
    .or_else(|| plan(args))
    .or_else(|| query(args))
    .or_else(|| {
        first(
            args,
            &[
                "message", "task", "prompt", "command", "code", "input", "text", "reason",
                "cell_id", "id",
            ],
        )
    })
    .or_else(|| args["ids"][0].as_str())
    .or_else(|| args.as_str())
    .or_else(|| args.as_object()?.values().find_map(Value::as_str))
    .unwrap_or(name);
    one_line(hint, 160)
}

// Older code-mode rollouts only retained the script. Extract a literal argument
// without running it.
fn literal(input: &str) -> Option<String> {
    let input = input.trim_start();
    if let Some(raw) = input.strip_prefix("String.raw`") {
        return raw.split_once('`').map(|(s, _)| s.to_owned());
    }
    let value = input;
    let quote = value.chars().next()?;
    if !matches!(quote, '"' | '\'' | '`') {
        return None;
    }
    if quote == '"' {
        return serde_json::Deserializer::from_str(value)
            .into_iter::<String>()
            .next()?
            .ok();
    }
    let mut chars = value[1..].chars();
    let mut result = String::new();
    while let Some(c) = chars.next() {
        if c == quote {
            return Some(result);
        }
        if c == '\\' {
            let Some(next) = chars.next() else { break };
            result.push(match next {
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                c => c,
            });
        } else {
            result.push(c);
        }
    }
    None
}

pub(crate) fn nested(script: &str) -> Option<(&str, String)> {
    let (_, tail) = script.split_once("tools.")?;
    let (name, args) = tail.split_once('(')?;
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    if name == "write_stdin" {
        let id = args
            .split_once("session_id")
            .and_then(|(_, tail)| tail.trim_start_matches(['"', '\'', ' ']).strip_prefix(':'))
            .map(|s| {
                s.trim_start()
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
            })
            .filter(|s| !s.is_empty());
        let title = id.map_or_else(
            || "Continue shell process".to_owned(),
            |id| format!("Continue process {id}"),
        );
        return Some((name, title));
    }
    let arg = literal(args)
        .or_else(|| {
            [
                "cmd", "command", "path", "query", "q", "step", "title", "code", "prompt",
            ]
            .iter()
            .find_map(|key| {
                let (_, value) = args.split_once(key)?;
                literal(
                    value
                        .trim_start_matches(['"', '\'', ' '])
                        .strip_prefix(':')?,
                )
            })
        })
        .unwrap_or_else(|| name.to_owned());
    Some((name, arg))
}

pub(crate) fn status(v: &Value) -> ToolStatus {
    use ToolStatus::*;
    if matches!(string(v, "status"), "declined" | "denied" | "rejected") {
        return Denied;
    }
    if v["result"]["isError"] == true
        || v["exit_code"].as_i64().is_some_and(|code| code != 0)
        || v["success"] == false
    {
        return Error;
    }
    match string(v, "status") {
        "failed" | "error" | "cancelled" | "canceled" | "incomplete" => Error,
        "completed" | "success" | "succeeded" => Ok,
        _ => Pending,
    }
}

pub(crate) fn call(v: &Value, search: bool) -> ToolCall {
    let ty = string(v, "type");
    let name = first(v, &["name", "type"]).unwrap_or("tool");
    let namespace = string(v, "namespace");
    let args = arguments(v);
    let mut call = ToolCall {
        name: if namespace.is_empty() {
            name.into()
        } else {
            format!("{namespace}.{name}")
        },
        call_id: first(v, &["call_id", "id"]).unwrap_or_default().to_owned(),
        kind: kind(name, namespace),
        title: title(&args, name),
        ..ToolCall::default()
    };
    let mut input = if let Some(s) = args.as_str() {
        s.to_owned()
    } else if search || name == "apply_patch" {
        args.to_string()
    } else {
        String::new()
    };
    if matches!(ty, "web_search_call" | "image_generation_call") {
        call.status = status(v);
        if call.status == ToolStatus::Pending
            && (v.get("status").is_none() || v["result"].as_str().is_some_and(|s| !s.is_empty()))
        {
            call.status = ToolStatus::Ok
        }
        if let Some(prompt) = v["revised_prompt"].as_str() {
            call.title = one_line(prompt, 160);
            input = prompt.into()
        }
    }
    let targeted_wait = name == "wait" && (args["ids"].is_array() || args["targets"].is_array());
    if matches!(name, "exec" | "code_mode" | "exec_js")
        && let Some((nested, arg)) = nested(first(&args, &["code", "script"]).unwrap_or(&input))
    {
        call.kind = kind(nested, "");
        call.title = if nested == arg && call.kind == ToolKind::Shell {
            one_line(
                input
                    .lines()
                    .find(|s| !s.trim_start().starts_with("//"))
                    .unwrap_or(&arg),
                160,
            )
        } else {
            one_line(&arg, 160)
        };
        if nested == "apply_patch" {
            edit(&mut call, &patch::parse(&arg));
        }
    } else if matches!(name, "exec" | "code_mode" | "exec_js") {
        let script = first(&args, &["code", "script"]).unwrap_or(&input).trim();
        call.title = one_line(
            if script.starts_with("// @exec") {
                script.split_once('\n').map_or(script, |(_, s)| s)
            } else {
                script
            },
            160,
        );
    } else if name == "apply_patch" {
        edit(
            &mut call,
            &patch::parse(first(&args, &["patch", "input"]).unwrap_or(&input)),
        );
    } else if call.kind == ToolKind::Shell {
        let cmd = shell(&args);
        if !cmd.is_empty() {
            if let Some(description) = first(&args, &["description", "justification", "title"]) {
                call.title = one_line(description, 160);
                call.subtitle = Some(one_line(&cmd, 240));
            } else {
                call.title = one_line(&cmd, 180);
            }
            input = cmd;
        }
    } else if agent_action(name) || targeted_wait {
        if call.title == name {
            call.title = match name {
                "wait_agent" | "wait" => "Wait for agent updates",
                "list_agents" => "List agents",
                _ => name,
            }
            .to_owned();
        }
        if let Some(target) = args["targets"][0].as_str() {
            call.title = one_line(target, 160)
        }
        call.child = first(&args, &["agent_id", "thread_id", "id"])
            .or_else(|| args["ids"][0].as_str())
            .or_else(|| first(&args, &["target"]).filter(|t| t.len() == 36 && t.contains('-')))
            .map(str::to_owned);
    }
    if call.title == "web_search_call" {
        call.title = "Browse the web".into()
    }
    if call.title.trim().is_empty() || call.title.starts_with('{') {
        call.title = call.name.clone();
    }
    if search {
        call.text = Some(clip(&input, SEARCH_LIMIT).to_owned());
    }
    call
}

fn edit(call: &mut ToolCall, files: &[hh_core::FileDiff]) {
    if let Some((title, delta)) = patch::summary(files) {
        call.title = one_line(&title, 180);
        call.delta = Some(delta);
    }
}

pub(crate) fn duration(v: &Value) -> Option<u64> {
    if let Some(ms) = v["duration_ms"]
        .as_u64()
        .or_else(|| v["durationMs"].as_u64())
    {
        return Some(ms);
    }
    let d = &v["duration"];
    Some(
        d["secs"]
            .as_u64()?
            .saturating_mul(1000)
            .saturating_add(d["nanos"].as_u64().unwrap_or_default() / 1_000_000),
    )
}

// Skip aggregated_output, the largest field on a command, when opening for
// reading.
pub(crate) fn command_header(raw: &str) -> Option<ToolCall> {
    #[derive(Deserialize)]
    struct Completion {
        item: Command,
        started_at_ms: Option<u64>,
        completed_at_ms: Option<u64>,
    }
    #[derive(Deserialize, serde::Serialize)]
    struct Command {
        #[serde(rename = "type")]
        kind: String,
        id: String,
        command: Value,
        cwd: Option<String>,
        parsed_cmd: Option<Value>,
        duration: Option<Value>,
        duration_ms: Option<u64>,
        status: Option<String>,
        exit_code: Option<i64>,
    }
    let record = serde_json::from_str::<Completion>(raw).ok()?;
    if record.item.kind != "CommandExecution" {
        return None;
    }
    let ms = record
        .completed_at_ms
        .zip(record.started_at_ms)
        .map(|(end, start)| end.saturating_sub(start));
    completed(&serde_json::to_value(record.item).ok()?, ms, false)
}

pub(crate) fn completed(v: &Value, ms: Option<u64>, search: bool) -> Option<ToolCall> {
    use ToolKind::*;
    let ty = string(v, "type");
    let (name, kind) = match ty {
        "CommandExecution" | "exec_command_end" => ("exec_command", Shell),
        "FileChange" | "patch_apply_end" => ("apply_patch", Edit),
        "ImageView" | "view_image_tool_call" => ("view_image", Image),
        "McpToolCall" | "mcp_tool_call_end" => ("mcp", Mcp),
        "Extension" if v["kind"] == "image_gen.generation" => ("image_generation_call", Image),
        "Extension" if v["kind"] == "web.search" => ("web_search_call", Web),
        "WebSearch" | "web_search_end" => ("web_search_call", Web),
        "Plan" => ("plan", Plan),
        _ => return None,
    };
    let mut call = ToolCall {
        call_id: first(v, &["call_id", "id"]).unwrap_or_default().to_owned(),
        name: name.into(),
        kind,
        status: status(v),
        ms: duration(v).or(ms),
        ..ToolCall::default()
    };
    if call.status == ToolStatus::Pending {
        call.status = ToolStatus::Ok
    }
    match kind {
        Shell => {
            let cmd = command(&v["command"]);
            call.title = one_line(&cmd, 180);
            if let Some([parsed]) = v["parsed_cmd"].as_array().map(Vec::as_slice) {
                let path = first(parsed, &["path"]);
                match (string(parsed, "type"), path) {
                    ("read", Some(path)) => {
                        call.kind = Read;
                        call.title = one_line(path, 180);
                    }
                    ("list_files", Some(path)) => {
                        call.kind = Search;
                        call.title = one_line(path, 180);
                    }
                    ("search", _) if let Some(query) = first(parsed, &["query", "pattern"]) => {
                        call.kind = Search;
                        call.title = one_line(query, 180);
                        call.subtitle = path.map(|path| one_line(path, 180));
                    }
                    _ => {}
                }
            }
        }
        Edit => edit(&mut call, &patch::changes(&v["changes"])),
        Mcp => {
            let x = v.get("invocation").unwrap_or(v);
            call.name = format!("mcp__{}__{}", string(x, "server"), string(x, "tool"));
            call.title = title(&x["arguments"], string(x, "tool"));
        }
        Web => {
            call.title = one_line(
                query(v).or_else(|| query(&v["action"])).unwrap_or(name),
                160,
            )
        }
        _ => {
            call.title = one_line(
                first(v, &["path", "revisedPrompt", "text"]).unwrap_or(name),
                160,
            )
        }
    }
    if call.title == "web_search_call" {
        call.title = "Browse the web".into()
    }
    if call.title.trim().is_empty() || call.title.starts_with('{') {
        call.title = call.name.clone()
    }
    if search {
        let input = match kind {
            Shell => command(&v["command"]),
            Edit => v["changes"].to_string(),
            Mcp => v.get("invocation").unwrap_or(v)["arguments"].to_string(),
            _ => call.title.clone(),
        };
        let mut text = clip(&input, SEARCH_LIMIT).to_owned();
        if let Some(out) = first(v, &["aggregated_output", "stdout", "stderr", "output"]) {
            append(&mut text, out);
        } else if kind == Mcp || kind == Web {
            let limit = text.len() + 1 + SEARCH_LIMIT;
            let output = if kind == Mcp {
                &v["result"]["content"]
            } else {
                &v["results"]
            };
            for part in output.as_array().into_iter().flatten() {
                if let Some(s) = first(part, &["text", "snippet", "title"]) {
                    append(&mut text, s)
                }
                if text.len() >= limit {
                    text.truncate(text.floor_char_boundary(limit));
                    break;
                }
            }
        }
        call.text = Some(text);
    }
    Some(call)
}

pub(crate) fn append(input: &mut String, output: &str) {
    if !output.is_empty() {
        input.push('\n');
        input.push_str(clip(output, SEARCH_LIMIT));
    }
}
