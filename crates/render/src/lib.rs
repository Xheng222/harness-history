//! Turns transcript text into HTML. Everything is escaped here, so the output
//! can be inserted into a page as it is.

mod ansi;
mod diff;
mod highlight;
mod markdown;

pub use ansi::ansi;
pub use diff::diff;
pub use highlight::code;
pub use markdown::markdown;
pub use markdown::typed;

fn escape_into(out: &mut String, text: &str) {
    let mut rest = text;
    while let Some(at) = rest.find(['<', '>', '&', '"']) {
        out.push_str(&rest[..at]);
        out.push_str(match rest.as_bytes()[at] {
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'&' => "&amp;",
            _ => "&quot;",
        });
        rest = &rest[at + 1..];
    }
    out.push_str(rest);
}
