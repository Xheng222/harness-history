use crate::escape_into;

/// Render program output: SGR colors become spans, other escapes are dropped, and a line
/// that was redrawn with carriage returns keeps its last state.
pub fn ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 32);
    let mut style = Style::default();
    out.push_str("<pre><code>");
    for line in text.split_inclusive('\n') {
        let (line, end) = match line.strip_suffix('\n') {
            Some(line) => (line.trim_end_matches('\r'), "\n"),
            None => (line, ""),
        };
        render(
            &mut out,
            line.rsplit('\r').next().unwrap_or(line),
            &mut style,
        );
        out.push_str(end);
    }
    out.push_str("</code></pre>");
    out
}

#[derive(Default, Clone, Copy, PartialEq)]
struct Style {
    /// 0 to 15.
    color: Option<u8>,
    bold: bool,
    dim: bool,
}

fn render(out: &mut String, line: &str, style: &mut Style) {
    let mut rest = line;
    while let Some(at) = rest.find('\u{1b}') {
        push(out, &rest[..at], *style);
        rest = &rest[at + 1..];
        if let Some(sequence) = rest.strip_prefix('[') {
            let end = sequence.find(|char: char| ('@'..='~').contains(&char));
            let Some(end) = end else { return };
            if sequence.as_bytes()[end] == b'm' {
                style.apply(&sequence[..end]);
            }
            rest = &sequence[end + 1..];
        } else if let Some(sequence) = rest.strip_prefix(']') {
            let end = sequence.find(['\u{7}', '\u{1b}']).unwrap_or(sequence.len());
            rest = sequence[end..].trim_start_matches(['\u{7}', '\u{1b}', '\\']);
        }
    }
    push(out, rest, *style);
}

fn push(out: &mut String, text: &str, style: Style) {
    if text.is_empty() {
        return;
    }
    if style == Style::default() {
        return escape_into(out, text);
    }
    out.push_str("<i class=\"");
    if let Some(color) = style.color {
        out.push_str(&format!("a{color}"));
    }
    if style.bold {
        out.push_str(" ab");
    }
    if style.dim {
        out.push_str(" ad");
    }
    out.push_str("\">");
    escape_into(out, text);
    out.push_str("</i>");
}

impl Style {
    fn apply(&mut self, codes: &str) {
        let mut codes = codes
            .split([';', ':'])
            .map(|code| code.parse().unwrap_or(0u8));
        while let Some(code) = codes.next() {
            match code {
                0 => *self = Self::default(),
                1 => self.bold = true,
                2 => self.dim = true,
                22 => (self.bold, self.dim) = (false, false),
                30..=37 => self.color = Some(code - 30),
                90..=97 => self.color = Some(code - 82),
                39 => self.color = None,
                38 | 48 => {
                    let index = match codes.next() {
                        Some(5) => codes.next(),
                        Some(2) => {
                            codes.by_ref().take(3).for_each(drop);
                            None
                        }
                        _ => None,
                    };
                    if code == 38 {
                        self.color = index.filter(|index| *index < 16);
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ansi;

    fn body(text: &str) -> String {
        let html = ansi(text);
        html["<pre><code>".len()..html.len() - "</code></pre>".len()].to_owned()
    }

    #[test]
    fn renders_colors() {
        assert_eq!(
            body("\u{1b}[1;32mok\u{1b}[0m <a>"),
            "<i class=\"a2 ab\">ok</i> &lt;a&gt;"
        );
        assert_eq!(body("\u{1b}[38;5;9mx\u{1b}[39my"), "<i class=\"a9\">x</i>y");
    }

    #[test]
    fn drops_other_escapes() {
        assert_eq!(body("\u{1b}[2K\u{1b}[1Gdone\u{1b}]0;title\u{7}!"), "done!");
    }

    #[test]
    fn keeps_the_last_redraw() {
        assert_eq!(body("10%\r50%\r100%\r\nend"), "100%\nend");
    }
}
