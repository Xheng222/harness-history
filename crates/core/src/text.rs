use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::model::Millis;

/// Longest input or output of a tool call that is kept for search, in bytes.
pub const SEARCH_LIMIT: usize = 64 << 10;

/// The first `limit` bytes, cut at a character boundary.
pub fn clip(text: &str, limit: usize) -> &str {
    &text[..text.floor_char_boundary(limit)]
}

/// Collapse all whitespace and shorten to `limit` characters.
pub fn one_line(text: &str, limit: usize) -> String {
    let mut line = String::new();
    let mut count = 0;
    for word in text.split_whitespace() {
        if count > 0 {
            line.push(' ');
            count += 1;
        }
        for char in word.chars() {
            if count >= limit {
                line.push('…');
                return line;
            }
            line.push(char);
            count += 1;
        }
    }
    line
}

/// Parse an RFC 3339 timestamp.
pub fn millis(timestamp: &str) -> Option<Millis> {
    let at = OffsetDateTime::parse(timestamp, &Rfc3339).ok()?;
    Some((at.unix_timestamp_nanos() / 1_000_000) as Millis)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_line_counts_characters() {
        assert_eq!(one_line("  同步\n\n上游  代码 ", 20), "同步 上游 代码");
        assert_eq!(one_line("同步上游代码", 4), "同步上游…");
        assert_eq!(one_line("同步上游", 4), "同步上游");
    }

    #[test]
    fn clip_respects_boundaries() {
        assert_eq!(clip("同步", 4), "同");
        assert_eq!(clip("ab", 9), "ab");
    }

    #[test]
    fn parses_timestamps() {
        assert_eq!(millis("2026-12-26T13:28:08.309Z"), Some(1_798_291_688_309));
        assert_eq!(millis("yesterday"), None);
    }
}
