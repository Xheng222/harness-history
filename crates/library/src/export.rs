use std::fmt::Write;

use hh_core::Author;
use hh_core::Body;
use hh_core::NoticeKind;
use hh_core::Transcript;

/// The conversation as Markdown. Tool calls are listed, their output is left
/// out.
pub fn markdown(title: &str, harness: &str, transcript: &Transcript) -> String {
    let head = &transcript.head;
    let mut out = format!("# {title}\n\n");
    let facts = [
        ("Harness", Some(harness.to_owned())),
        ("Project", head.cwd.clone()),
        (
            "Model",
            Some(head.models.join(", ")).filter(|models| !models.is_empty()),
        ),
        ("Started", head.started_at.and_then(timestamp)),
        ("Updated", head.updated_at.and_then(timestamp)),
    ];
    for (name, value) in facts {
        if let Some(value) = value {
            let _ = writeln!(out, "- {name}: {value}");
        }
    }
    let mut in_list = false;
    let mut speaker = "";
    for item in transcript.items.iter().filter(|item| !item.superseded) {
        let (name, text) = match &item.body {
            Body::Prompt(prompt) if prompt.author == Author::Agent => ("Agent", &prompt.text),
            Body::Prompt(prompt) => ("User", &prompt.text),
            Body::Reply { text } => ("Assistant", text),
            Body::Tool(call) => {
                let separator = if in_list { "" } else { "\n" };
                let title = call.title.replace('`', "'");
                let _ = writeln!(out, "{separator}- **{}** `{title}`", call.name);
                in_list = true;
                continue;
            }
            Body::Notice(notice) if notice.kind == NoticeKind::Compaction => {
                out.push_str("\n---\n");
                in_list = false;
                continue;
            }
            _ => continue,
        };
        // Tool calls between two replies do not start a new heading.
        if name != speaker || name == "User" {
            let _ = write!(out, "\n## {name}\n");
            speaker = name;
        }
        let _ = write!(out, "\n{}\n", text.trim());
        in_list = false;
    }
    out
}

fn timestamp(at: i64) -> Option<String> {
    let at = time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(at) * 1_000_000).ok()?;
    let offset = time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC);
    let format = time::macros::format_description!("[year]-[month]-[day] [hour]:[minute]");
    at.to_offset(offset).format(format).ok()
}

#[cfg(test)]
mod tests {
    use hh_core::Head;
    use hh_core::Item;
    use hh_core::Prompt;
    use hh_core::ToolCall;

    use super::*;

    #[test]
    fn groups_a_turn_under_one_heading() {
        let item = |body| Item {
            at: None,
            spans: Vec::new(),
            superseded: false,
            body,
        };
        let call = ToolCall {
            name: "Bash".into(),
            title: "List".into(),
            ..ToolCall::default()
        };
        let transcript = Transcript {
            head: Head::default(),
            items: vec![
                item(Body::Prompt(Prompt {
                    text: "Hi".into(),
                    ..Prompt::default()
                })),
                item(Body::Reply {
                    text: "Looking.".into(),
                }),
                item(Body::Tool(call)),
                item(Body::Reply {
                    text: "Done.".into(),
                }),
            ],
        };
        let text = markdown("T", "Claude Code", &transcript);
        let expected =
            "\n## User\n\nHi\n\n## Assistant\n\nLooking.\n\n- **Bash** `List`\n\nDone.\n";
        assert!(text.ends_with(expected), "{text}");
    }
}
