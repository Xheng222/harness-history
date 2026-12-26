use std::ops::Range;
use std::sync::LazyLock;

use syntect::parsing::ParseState;
use syntect::parsing::Scope;
use syntect::parsing::ScopeStack;
use syntect::parsing::SyntaxReference;
use syntect::parsing::SyntaxSet;

use crate::escape_into;

/// Longer sources are shown without colors.
const LIMIT: usize = 200 << 10;

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);

/// CSS class by scope prefix. The innermost matching scope decides, and of its
/// prefixes the first one listed here.
static CLASSES: LazyLock<Vec<(Scope, &str)>> = LazyLock::new(|| {
    let classes = [
        ("comment", "c"),
        ("punctuation.definition.comment", "c"),
        ("string", "s"),
        ("constant.character.escape", "e"),
        ("constant.numeric", "n"),
        ("constant.language", "n"),
        ("constant", "n"),
        ("keyword.operator", "o"),
        ("keyword", "k"),
        ("storage", "k"),
        ("entity.name.function", "f"),
        ("support.function", "f"),
        ("variable.function", "f"),
        ("entity.name.tag", "k"),
        ("entity.other.attribute-name", "a"),
        ("entity.name", "t"),
        ("support.type", "t"),
        ("support.class", "t"),
        ("meta.mapping.key string", "a"),
        ("variable.parameter", "v"),
        ("variable.other.member", "a"),
        ("markup.heading", "t"),
        ("markup.raw", "s"),
        ("markup.inserted", "s"),
        ("markup.deleted", "e"),
    ];
    classes
        .iter()
        .filter_map(|(scope, class)| Some((Scope::new(scope).ok()?, *class)))
        .collect()
});

/// `<pre><code>` with one span per token.
pub fn code(lang: Option<&str>, text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    out.push_str("<pre><code>");
    let mut highlighter = Highlighter::new(lang, text.len());
    for line in text.split_inclusive('\n') {
        highlighter.line(&mut out, line, None);
    }
    out.push_str("</code></pre>");
    out
}

/// Highlights consecutive lines of one source.
pub struct Highlighter(Option<(ParseState, ScopeStack)>);

impl Highlighter {
    /// `bytes` is the length of everything that is shown together.
    pub fn new(lang: Option<&str>, bytes: usize) -> Self {
        let syntax = lang.filter(|_| bytes <= LIMIT).and_then(find);
        Self(syntax.map(|syntax| (ParseState::new(syntax), ScopeStack::new())))
    }

    /// Append one line. `mark` is a byte range to emphasize.
    pub fn line(&mut self, out: &mut String, line: &str, mark: Option<Range<usize>>) {
        let ops = match &mut self.0 {
            Some((state, _)) => state.parse_line(line, &SYNTAXES).unwrap_or_default(),
            None => Vec::new(),
        };
        let mut start = 0;
        if let Some((_, stack)) = &mut self.0 {
            for (at, op) in ops {
                let at = at.clamp(start, line.len());
                token(out, line, start..at, class(stack), &mark);
                start = at;
                let _ = stack.apply(&op);
            }
            token(out, line, start..line.len(), class(stack), &mark);
        } else {
            token(out, line, 0..line.len(), None, &mark);
        }
    }
}

fn find(lang: &str) -> Option<&'static SyntaxReference> {
    let lang = match lang {
        "shell" | "console" | "sh" | "zsh" => "bash",
        "jsonl" | "json5" | "jsonc" => "json",
        "mjs" | "cjs" | "jsx" => "js",
        "mts" | "cts" => "ts",
        "pwsh" => "powershell",
        lang => lang,
    };
    let syntax = SYNTAXES.find_syntax_by_token(lang)?;
    (syntax.name != "Plain Text").then_some(syntax)
}

fn class(stack: &ScopeStack) -> Option<&'static str> {
    stack.as_slice().iter().rev().find_map(|scope| {
        CLASSES
            .iter()
            .find(|(prefix, _)| prefix.is_prefix_of(*scope))
            .map(|(_, class)| *class)
    })
}

fn token(
    out: &mut String,
    line: &str,
    range: Range<usize>,
    class: Option<&str>,
    mark: &Option<Range<usize>>,
) {
    if range.is_empty() {
        return;
    }
    if let Some(mark) = mark {
        let start = mark.start.clamp(range.start, range.end);
        let end = mark.end.clamp(range.start, range.end);
        if start < end {
            span(out, &line[range.start..start], class);
            out.push_str("<mark>");
            span(out, &line[start..end], class);
            out.push_str("</mark>");
            span(out, &line[end..range.end], class);
            return;
        }
    }
    span(out, &line[range], class);
}

fn span(out: &mut String, text: &str, class: Option<&str>) {
    match class.filter(|_| !text.trim().is_empty()) {
        Some(class) => {
            out.push_str("<i class=");
            out.push_str(class);
            out.push('>');
            escape_into(out, text);
            out.push_str("</i>");
        }
        None => escape_into(out, text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_known_languages() {
        let html = code(Some("rust"), "let a = \"<b>\";\n");
        assert!(html.contains("<i class=k>let</i>"), "{html}");
        assert!(html.contains("&lt;b&gt;"), "{html}");
        for lang in [
            "ts",
            "tsx",
            "python",
            "bash",
            "toml",
            "powershell",
            "json",
            "css",
            "html",
        ] {
            assert!(find(lang).is_some(), "{lang}");
        }
    }

    #[test]
    fn escapes_unknown_languages() {
        assert_eq!(code(Some("nope"), "a<b"), "<pre><code>a&lt;b</code></pre>");
    }
}
