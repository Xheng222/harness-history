use std::fmt::Write;
use std::ops::Range;
use std::path::Path;

use hh_core::FileDiff;

use crate::highlight::Highlighter;

/// Rows of a unified diff with line numbers. The path is left to the caller.
pub fn diff(diff: &FileDiff) -> String {
    let lang = Path::new(&diff.path)
        .extension()
        .and_then(|extension| extension.to_str());
    let lines = diff.hunks.iter().flat_map(|hunk| &hunk.lines);
    let bytes = lines.map(String::len).sum();
    let mut out = String::from("<div class=\"diff\">");
    for (index, hunk) in diff.hunks.iter().enumerate() {
        if index > 0 {
            out.push_str("<div class=\"gap\"></div>");
        }
        let numbered = hunk.old_start > 0 || hunk.new_start > 0;
        let (mut old, mut new) = (hunk.old_start, hunk.new_start);
        let marks = marks(&hunk.lines);
        let mut before = Highlighter::new(lang, bytes);
        let mut after = Highlighter::new(lang, bytes);
        for (line, mark) in hunk.lines.iter().zip(marks) {
            let (sign, text) = match line.as_bytes().first() {
                Some(b'+') => ('+', &line[1..]),
                Some(b'-') => ('-', &line[1..]),
                Some(b' ') => (' ', &line[1..]),
                Some(b'\\') => continue,
                _ => (' ', line.as_str()),
            };
            let (class, number) = match sign {
                '+' => ("add", new),
                '-' => ("del", old),
                _ => ("", new),
            };
            let _ = write!(out, "<div class=\"{class}\"><b>");
            if numbered {
                let _ = write!(out, "{number}");
            }
            out.push_str("</b><code>");
            let text = format!("{text}\n");
            if sign == '-' {
                before.line(&mut out, &text, mark);
            } else {
                after.line(&mut out, &text, mark);
            }
            if sign == ' ' {
                before.line(&mut String::new(), &text, None);
            }
            out.push_str("</code></div>");
            old += u32::from(sign != '+');
            new += u32::from(sign != '-');
        }
    }
    out.push_str("</div>");
    out
}

/// The changed middle of each line in a block where every removed line has a
/// counterpart.
fn marks(lines: &[String]) -> Vec<Option<Range<usize>>> {
    let mut marks = vec![None; lines.len()];
    let run = |start: usize, sign: char| {
        lines[start..]
            .iter()
            .take_while(|line| line.starts_with(sign))
            .count()
    };
    let mut at = 0;
    while at < lines.len() {
        let removed = run(at, '-');
        let added = run(at + removed, '+');
        if removed > 0 && removed == added {
            for pair in at..at + removed {
                if let Some((old, new)) = changed(&lines[pair][1..], &lines[pair + removed][1..]) {
                    marks[pair] = Some(old);
                    marks[pair + removed] = Some(new);
                }
            }
        }
        at += (removed + added).max(1);
    }
    marks
}

/// Differing middle of two similar lines, or nothing when they have little in
/// common.
fn changed(old: &str, new: &str) -> Option<(Range<usize>, Range<usize>)> {
    let same = |(a, b): &(char, char)| a == b;
    let prefix: usize = old
        .chars()
        .zip(new.chars())
        .take_while(same)
        .map(|(char, _)| char.len_utf8())
        .sum();
    let suffix: usize = old[prefix..]
        .chars()
        .rev()
        .zip(new[prefix..].chars().rev())
        .take_while(same)
        .map(|(char, _)| char.len_utf8())
        .sum();
    let shared = old[..prefix].trim_start().len() + suffix;
    let longest = old.trim_start().len().max(new.trim_start().len());
    (shared * 2 >= longest).then(|| (prefix..old.len() - suffix, prefix..new.len() - suffix))
}

#[cfg(test)]
mod tests {
    use hh_core::Change;
    use hh_core::Hunk;

    use super::*;

    #[test]
    fn numbers_lines_and_marks_changes() {
        let lines = [" a", "-let x = 1;", "+let x = 2;", " b"]
            .map(String::from)
            .to_vec();
        let hunks = vec![Hunk {
            old_start: 4,
            new_start: 5,
            lines,
        }];
        let html = diff(&FileDiff {
            path: "a.txt".into(),
            change: Change::Update,
            hunks,
        });
        assert!(
            html.contains("<div class=\"del\"><b>5</b><code>let x = <mark>1</mark>;"),
            "{html}"
        );
        assert!(
            html.contains("<div class=\"add\"><b>6</b><code>let x = <mark>2</mark>;"),
            "{html}"
        );
        assert!(html.contains("<b>7</b><code>b"), "{html}");
    }

    #[test]
    fn large_diffs_have_no_colors() {
        let html = |hunks: usize| {
            let lines = vec!["+let a = 1;".to_owned(); 1000];
            let hunk = Hunk {
                old_start: 0,
                new_start: 1,
                lines,
            };
            diff(&FileDiff {
                path: "a.rs".into(),
                change: Change::Update,
                hunks: vec![hunk; hunks],
            })
        };
        assert!(html(1).contains("<i class=k>let</i>"));
        assert!(!html(40).contains("<i class="));
    }

    #[test]
    fn unrelated_lines_have_no_marks() {
        assert_eq!(changed("abc", "xyz"), None);
        assert_eq!(changed("同步上游", "同步下游"), Some((6..9, 6..9)));
    }
}
