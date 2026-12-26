use pulldown_cmark::CodeBlockKind;
use pulldown_cmark::CowStr;
use pulldown_cmark::Event;
use pulldown_cmark::Options;
use pulldown_cmark::Parser;
use pulldown_cmark::Tag;
use pulldown_cmark::TagEnd;
use pulldown_cmark::html;

use crate::escape_into;
use crate::highlight;

/// Render Markdown. Raw HTML is shown as text and images become links, so a
/// transcript cannot load anything from the network.
pub fn markdown(text: &str) -> String {
    render(text, false)
}

/// Render a message that a person typed: every line break and backslash stays.
pub fn typed(text: &str) -> String {
    render(text, true)
}

fn render(text: &str, typed: bool) -> String {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES;
    let mut events = Vec::new();
    let mut fence: Option<(String, String)> = None;
    let mut links = 0;
    let mut end = 0;
    for (event, range) in Parser::new_ext(text, options).into_offset_iter() {
        // The parser drops the backslash of an escape, which starts a new piece of
        // text.
        let is_text = matches!(event, Event::Text(_)) && fence.is_none();
        if is_text && range.start > end && keeps_backslash(text, range.start, typed) {
            events.push(Event::Text("\\".into()));
        }
        if !matches!(event, Event::Start(_) | Event::End(_)) {
            end = range.end;
        }
        match event {
            Event::SoftBreak if typed => events.push(Event::HardBreak),
            Event::Start(Tag::CodeBlock(kind)) => {
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => {
                        let word = info.split([' ', ',', '{']).next().unwrap_or_default();
                        word.to_lowercase()
                    }
                    CodeBlockKind::Indented => String::new(),
                };
                fence = Some((lang, String::new()));
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some((lang, code)) = fence.take() {
                    events.push(Event::Html(code_block(&lang, &code).into()));
                }
            }
            Event::Text(text) => match &mut fence {
                Some((_, code)) => code.push_str(&text),
                None if links == 0 => linkify(text, &mut events),
                None => events.push(Event::Text(text)),
            },
            Event::Html(html) | Event::InlineHtml(html) => events.push(match &*html {
                "<br>" | "<br/>" | "<br />" => Event::HardBreak,
                _ => Event::Text(html),
            }),
            Event::Start(Tag::Image {
                link_type,
                dest_url,
                title,
                id,
            }) => {
                links += 1;
                events.push(Event::Start(Tag::Link {
                    link_type,
                    dest_url,
                    title,
                    id,
                }));
            }
            Event::End(TagEnd::Image) => {
                links -= 1;
                events.push(Event::End(TagEnd::Link));
            }
            Event::Start(tag @ Tag::Link { .. }) => {
                links += 1;
                events.push(Event::Start(tag));
            }
            Event::End(TagEnd::Link) => {
                links -= 1;
                events.push(Event::End(TagEnd::Link));
            }
            Event::Start(tag @ Tag::Table(_)) => {
                events.push(Event::Html("<div class=\"table\">".into()));
                events.push(Event::Start(tag));
            }
            Event::End(TagEnd::Table) => {
                events.push(Event::End(TagEnd::Table));
                events.push(Event::Html("</div>".into()));
            }
            event => events.push(event),
        }
    }
    let mut out = String::with_capacity(text.len() * 3 / 2);
    html::push_html(&mut out, events.into_iter());
    out
}

/// Whether the character at `at` was escaped with a backslash that was meant to
/// be read, as in `C:\work\.git`.
fn keeps_backslash(text: &str, at: usize, typed: bool) -> bool {
    let (before, after) = text.split_at(at);
    let Some(before) = before.strip_suffix('\\') else {
        return false;
    };
    typed || after.starts_with('.') && before.ends_with(char::is_alphabetic)
}

fn code_block(lang: &str, code: &str) -> String {
    let mut out = String::from("<figure class=\"code\" data-lang=\"");
    escape_into(&mut out, lang);
    out.push_str("\">");
    out.push_str(&highlight::code(
        Some(lang).filter(|lang| !lang.is_empty()),
        code,
    ));
    out.push_str("</figure>");
    out
}

/// Turn bare URLs into links.
fn linkify<'a>(text: CowStr<'a>, events: &mut Vec<Event<'a>>) {
    let find = |text: &str| {
        let mut starts = text.match_indices("http").map(|(at, _)| at);
        starts.find(|at| {
            let rest = &text[at + 4..];
            rest.starts_with("://") || rest.starts_with("s://")
        })
    };
    if find(&text).is_none() {
        events.push(Event::Text(text));
        return;
    }
    let mut rest: &str = &text;
    while let Some(start) = find(rest) {
        let is_end = |char: char| {
            char.is_whitespace() || !char.is_ascii() || matches!(char, '<' | '>' | '"' | '`')
        };
        let end = rest[start..]
            .find(is_end)
            .map_or(rest.len(), |len| start + len);
        let url = rest[start..end].trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '\'']);
        if start > 0 {
            events.push(Event::Text(rest[..start].to_owned().into()));
        }
        let mut link = String::from("<a href=\"");
        escape_into(&mut link, url);
        link.push_str("\">");
        escape_into(&mut link, url);
        link.push_str("</a>");
        events.push(Event::InlineHtml(link.into()));
        rest = &rest[start + url.len()..];
    }
    if !rest.is_empty() {
        events.push(Event::Text(rest.to_owned().into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_raw_html_as_text() {
        let html = markdown("a <script>alert(1)</script>\n\n<img src=x onerror=y>\n");
        assert!(
            !html.contains("<script") && !html.contains("<img"),
            "{html}"
        );
        assert!(html.contains("&lt;script&gt;"), "{html}");
    }

    #[test]
    fn keeps_backslashes_of_paths() {
        assert_eq!(markdown("in F:\\a\\.git"), "<p>in F:\\a\\.git</p>\n");
        assert_eq!(markdown("not \\*bold\\*"), "<p>not *bold*</p>\n");
        assert_eq!(typed("a \\* b\nc"), "<p>a \\* b<br />\nc</p>\n");
    }

    #[test]
    fn links_bare_urls_and_images() {
        let html = markdown("见 https://a.dev/x?a=1&b=2。 ![logo](b.png)");
        assert!(
            html.contains("<a href=\"https://a.dev/x?a=1&amp;b=2\">"),
            "{html}"
        );
        assert!(html.contains("<a href=\"b.png\">logo</a>"), "{html}");
    }

    #[test]
    fn links_every_url_of_a_long_line() {
        let count = 200_000;
        let html = markdown(&"http https://a.dev/x, (http://b.dev) ".repeat(count));
        assert_eq!(html.matches("<a href=\"https://a.dev/x\">").count(), count);
        assert_eq!(html.matches("<a href=\"http://b.dev\">").count(), count);
    }

    #[test]
    fn renders_code_and_tables() {
        let html = markdown("```rust\nfn a() {}\n```\n\n|a|b|\n|-|-|\n|1|2|\n");
        assert!(
            html.contains("<figure class=\"code\" data-lang=\"rust\"><pre>"),
            "{html}"
        );
        assert!(html.contains("<div class=\"table\"><table>"), "{html}");
    }
}
