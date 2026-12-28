//! Separates what the user typed from Antigravity and host envelopes, and
//! decodes `<SYSTEM_MESSAGE>` notifications.

use hh_core::text::one_line;

/// Tags whose whole content was injected by Antigravity or a host front end.
const STRIPPED: [&str; 12] = [
    "ADDITIONAL_METADATA",
    "USER_SETTINGS_CHANGE",
    "SYSTEM_REMINDER",
    "system-reminder",
    "t3_code_instructions",
    "t3_context",
    "runtime_info",
    "workspace_folders",
    "ide_opened_file",
    "ide_selection",
    "ide_diagnostics",
    "fork-boilerplate",
];

/// Outer tags that wrap the actual user prompt.
const UNWRAPPED: [&str; 2] = ["USER_REQUEST", "user_request"];

/// What a `SYSTEM_MESSAGE` step contains.
#[derive(Debug, PartialEq, Eq)]
pub enum SystemKind {
    /// Background task completion or system notice.
    Background { summary: String, body: String },
    /// Task or follow-up message delivered to a sub agent.
    AgentPrompt(String),
    /// Boilerplate or empty system step to skip.
    Ignore,
}

/// Clean a `USER_INPUT` string down to what the author typed.
pub fn clean_user(text: &str) -> String {
    let mut out = text.to_owned();
    for tag in STRIPPED {
        strip_tag(&mut out, tag);
    }
    for tag in UNWRAPPED {
        unwrap_tag(&mut out, tag);
    }
    // Strip again in case injected tags sat inside `<USER_REQUEST>`.
    for tag in STRIPPED {
        strip_tag(&mut out, tag);
    }
    for tag in UNWRAPPED {
        unwrap_tag(&mut out, tag);
    }
    let is_attachment =
        |line: &str| line.starts_with("[Attached image ") || line.starts_with("[Image: source: ");
    if out.lines().any(is_attachment) {
        out = out
            .lines()
            .filter(|line| !is_attachment(line))
            .collect::<Vec<_>>()
            .join("\n");
    }
    out.trim().to_owned()
}

/// Classify a `SYSTEM_MESSAGE` step.
pub fn classify_system(content: &str, is_agent: bool) -> SystemKind {
    let Some(inner) = system_message_body(content) else {
        // Inside a sub agent thread, an opening task envelope may omit the
        // `<SYSTEM_MESSAGE>` block.
        let cleaned = clean_user(content);
        if is_agent && !cleaned.is_empty() {
            return SystemKind::AgentPrompt(cleaned);
        }
        return SystemKind::Ignore;
    };
    if let Some((sender, body)) = parse_message_envelope(inner) {
        let body = body.trim();
        if body.is_empty() {
            return SystemKind::Ignore;
        }
        let is_task = sender.contains("/task-")
            || body.starts_with("Task id \"")
            || body.starts_with("Notification for task ");
        if is_agent && !is_task && sender != "system" {
            return SystemKind::AgentPrompt(body.to_owned());
        }
        let summary = background_summary(body);
        return SystemKind::Background {
            summary,
            body: body.to_owned(),
        };
    }
    if is_agent && !inner.is_empty() {
        return SystemKind::AgentPrompt(inner.to_owned());
    }
    if !inner.is_empty() {
        return SystemKind::Background {
            summary: one_line(inner, 160),
            body: inner.to_owned(),
        };
    }
    SystemKind::Ignore
}

/// Extract the body of `<SYSTEM_MESSAGE>\n...\n</SYSTEM_MESSAGE>`, skipping
/// preamble sentences that merely mention the tag name inline.
pub fn system_message_body(content: &str) -> Option<&str> {
    const OPEN: &str = "<SYSTEM_MESSAGE>";
    const CLOSE: &str = "</SYSTEM_MESSAGE>";
    let mut search_from = 0;
    while let Some(rel) = content[search_from..].find(OPEN) {
        let after_open = search_from + rel + OPEN.len();
        let rest = &content[after_open..];
        let newline = rest
            .as_bytes()
            .iter()
            .take_while(|b| b.is_ascii_whitespace())
            .any(|&b| b == b'\n');
        if newline {
            let trimmed = rest.trim_start();
            let body = match trimmed.rfind(CLOSE) {
                Some(end) => trimmed[..end].trim(),
                None => trimmed.trim(),
            };
            return (!body.is_empty()).then_some(body);
        }
        search_from = after_open;
    }
    let trimmed = content.trim();
    trimmed.starts_with("[Message]").then_some(trimmed)
}

/// Parse `[Message] timestamp=... sender=<sender> ... content=<body>`.
fn parse_message_envelope(inner: &str) -> Option<(&str, &str)> {
    let trimmed = inner.trim_start();
    if !trimmed.starts_with("[Message]") {
        return None;
    }
    let marker = " content=";
    let at = trimmed.find(marker)?;
    let header = &trimmed[..at];
    let body = &trimmed[at + marker.len()..];
    let sender = header
        .split_whitespace()
        .find_map(|token| token.strip_prefix("sender="))
        .unwrap_or_default();
    Some((sender, body))
}

fn background_summary(body: &str) -> String {
    if let Some(rest) = body.strip_prefix("Task id \"")
        && let Some((id, tail)) = rest.split_once('"')
    {
        let short_id = id.rsplit('/').next().unwrap_or(id);
        let first_line = tail.lines().next().unwrap_or_default().trim();
        let summary = format!("{short_id} {first_line}");
        return one_line(summary.trim_end_matches(':'), 160);
    }
    one_line(body.lines().next().unwrap_or(body), 160)
}

/// Remove every `<name ...>...</name>` span using linear scanning.
fn strip_tag(text: &mut String, name: &str) {
    let open = format!("<{name}");
    let close = format!("</{name}>");
    let mut from = 0;
    while let Some(rel) = text[from..].find(&open) {
        let start = from + rel;
        let after = start + open.len();
        let Some(next) = text.as_bytes().get(after).copied() else {
            break;
        };
        if next != b'>' && !next.is_ascii_whitespace() {
            from = after;
            continue;
        }
        let Some(open_end_rel) = text[after..].find('>') else {
            break;
        };
        let body_start = after + open_end_rel + 1;
        let Some(close_rel) = text[body_start..].find(&close) else {
            break;
        };
        let end = body_start + close_rel + close.len();
        text.replace_range(start..end, "");
    }
}

/// Remove `<name>` and `</name>` wrapper tags while keeping their inner text.
fn unwrap_tag(text: &mut String, name: &str) {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    while let Some(start) = text.find(&open) {
        let inner_start = start + open.len();
        let Some(close_rel) = text[inner_start..].find(&close) else {
            break;
        };
        let close_start = inner_start + close_rel;
        text.replace_range(close_start..close_start + close.len(), "");
        text.replace_range(start..inner_start, "");
    }
}

/// Strip Antigravity's `Created At:` / `Completed At:` header lines from
/// `GENERIC` tool outputs, returning `(cleaned_body, duration_ms)`.
pub fn strip_step_timestamps(content: &str) -> (&str, Option<u64>) {
    let mut rest = content;
    let mut created = None;
    let mut completed = None;
    loop {
        let line_end = rest.find('\n').unwrap_or(rest.len());
        let line = rest[..line_end].trim_end_matches('\r');
        if let Some(ts) = line.strip_prefix("Created At:") {
            created = hh_core::text::millis(ts.trim());
        } else if let Some(ts) = line.strip_prefix("Completed At:") {
            completed = hh_core::text::millis(ts.trim());
        } else {
            break;
        }
        if line_end == rest.len() {
            rest = "";
            break;
        }
        rest = &rest[line_end + 1..];
    }
    let ms = created
        .zip(completed)
        .map(|(start, end)| (end - start).max(0) as u64);
    (rest, ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_antigravity_and_t3_envelopes() {
        let raw = concat!(
            "<USER_REQUEST>\n<user_request>\nFix the parser\n</user_request>\n\n",
            "<t3_code_instructions>\nrules\n</t3_code_instructions>",
            "<runtime_info>info</runtime_info>\n</USER_REQUEST>\n",
            "<ADDITIONAL_METADATA>\nnow\n</ADDITIONAL_METADATA>\n",
            "<USER_SETTINGS_CHANGE>\nchanged\n</USER_SETTINGS_CHANGE>",
        );
        assert_eq!(clean_user(raw), "Fix the parser");
    }

    #[test]
    fn keeps_unclosed_tags_and_plain_text() {
        assert_eq!(
            clean_user("Explain <USER_REQUEST tag"),
            "Explain <USER_REQUEST tag"
        );
    }

    #[test]
    fn classifies_background_and_agent_system_messages() {
        let task = "The following is a <SYSTEM_MESSAGE> not sent by the \
                    user.\n\n<SYSTEM_MESSAGE>\n[Message] timestamp=2026-01-01T00:00:00Z \
                    sender=s1/task-4 priority=HIGH content=Task id \"s1/task-4\" finished with \
                    result:\nCommand exited with code 0.\n</SYSTEM_MESSAGE>";
        assert_eq!(
            classify_system(task, false),
            SystemKind::Background {
                summary: "task-4 finished with result".into(),
                body: "Task id \"s1/task-4\" finished with result:\nCommand exited with code 0."
                    .into(),
            }
        );

        let agent_msg = "<SYSTEM_MESSAGE>\n[Message] sender=root-1 content=Inspect the \
                         cache\n</SYSTEM_MESSAGE>";
        assert_eq!(
            classify_system(agent_msg, true),
            SystemKind::AgentPrompt("Inspect the cache".into())
        );
    }

    #[test]
    fn strips_created_and_completed_headers() {
        let raw = "Created At: 2026-05-01T10:00:00+00:00\nCompleted At: \
                   2026-05-01T10:00:02.500+00:00\nhello\nworld";
        let (body, ms) = strip_step_timestamps(raw);
        assert_eq!(body, "hello\nworld");
        assert_eq!(ms, Some(2500));
    }
}
