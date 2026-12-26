//! Separates what the user typed from what was wrapped around it.

/// Tags whose whole content was added by a front end or by Claude Code.
const INJECTED: [&str; 6] = [
    "system-reminder",
    "t3_context",
    "ide_opened_file",
    "ide_selection",
    "ide_diagnostics",
    "fork-boilerplate",
];

/// A user message that is not a prompt, or the prompt inside it.
#[derive(Debug, PartialEq)]
pub enum Input {
    Prompt(String),
    /// Slash command or `!` shell command, as typed.
    Command(String),
    CommandOutput,
    /// A background task reported back.
    Background(String),
    Interrupted,
    Empty,
}

pub fn classify(text: &str) -> Input {
    let text = text.trim_start();
    if text.starts_with("[Request interrupted by user") {
        return Input::Interrupted;
    }
    if text.starts_with("<command-") {
        let name = tag(text, "command-name").unwrap_or_default();
        let args = tag(text, "command-args").unwrap_or_default();
        return Input::Command(format!("{name} {args}").trim().to_owned());
    }
    if let Some(command) = tag(text, "bash-input") {
        return Input::Command(format!("! {command}"));
    }
    if text.starts_with("<local-command-stdout>")
        || text.starts_with("<local-command-stderr>")
        || text.starts_with("<bash-stdout>")
    {
        return Input::CommandOutput;
    }
    if text.starts_with("<local-command-caveat>") {
        return Input::Empty;
    }
    if let Some(notification) = tag(text, "task-notification") {
        return Input::Background(tag(notification, "summary").unwrap_or_default().to_owned());
    }
    let text = strip(text);
    if text.is_empty() {
        Input::Empty
    } else {
        Input::Prompt(text)
    }
}

/// Text without injected context.
pub fn strip(text: &str) -> String {
    let mut out = text.to_owned();
    for name in INJECTED {
        while let Some(start) = out.find(&format!("<{name}")) {
            let close = format!("</{name}>");
            let Some(end) = out[start..].find(&close) else {
                break;
            };
            out.replace_range(start..start + end + close.len(), "");
        }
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
    let out = out.trim();
    out.strip_prefix("Your directive:")
        .unwrap_or(out)
        .trim_start()
        .to_owned()
}

/// Content of the first `<name>…</name>`.
pub fn tag<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let start = text.find(&format!("<{name}>"))? + name.len() + 2;
    let end = text[start..].find(&format!("</{name}>"))?;
    Some(text[start..start + end].trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_injected_context() {
        let text = "修复 [Image: a.png]\n\n<t3_context version=\"1\">\n<context/>\n</t3_context>\n\
                    [Attached image \"a.png\" is saved at: C:\\a.png]";
        assert_eq!(classify(text), Input::Prompt("修复 [Image: a.png]".into()));
        let fork = "<fork-boilerplate>\nrules\n</fork-boilerplate>\n\nYour directive: read it";
        assert_eq!(classify(fork), Input::Prompt("read it".into()));
        assert_eq!(
            classify("<system-reminder>x</system-reminder>"),
            Input::Empty
        );
    }

    #[test]
    fn keeps_unclosed_tags() {
        assert_eq!(
            strip("what does <system-reminder mean?"),
            "what does <system-reminder mean?"
        );
    }

    #[test]
    fn reads_commands() {
        let text = "<command-name>/model</command-name>\n<command-message>model</command-message>\n\
                    <command-args>opus</command-args>";
        assert_eq!(classify(text), Input::Command("/model opus".into()));
        assert_eq!(
            classify("<bash-input>ls</bash-input>"),
            Input::Command("! ls".into())
        );
        assert_eq!(
            classify("<local-command-stdout>ok</local-command-stdout>"),
            Input::CommandOutput
        );
    }

    #[test]
    fn reads_notifications() {
        let text = "<task-notification>\n<task-id>b1</task-id>\n<summary>Build done</summary>\n\
                    </task-notification>";
        assert_eq!(classify(text), Input::Background("Build done".into()));
    }
}
