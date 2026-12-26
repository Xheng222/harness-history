use std::collections::HashSet;

use hh_core::text::one_line;
use regex::bytes::Regex;
use regex::bytes::RegexBuilder;
use serde::Serialize;
use ts_rs::TS;

use crate::index::Field;
use crate::index::Text;

/// Matches shown per session. All of them are counted.
const SHOWN: usize = 3;
/// Characters of context on each side of a match.
const CONTEXT: usize = 48;

/// Words that must all occur in the same message or tool call, ignoring case.
pub struct Query {
    terms: Vec<Regex>,
    field: Option<Field>,
}

/// Matches in one session.
#[derive(Debug, Clone, Default, Serialize, TS)]
#[ts(export)]
pub struct Found {
    pub key: String,
    /// The title contains all words.
    pub in_title: bool,
    pub count: u32,
    pub matches: Vec<Match>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct Match {
    pub thread: String,
    pub item: u32,
    pub field: Field,
    pub before: String,
    pub hit: String,
    pub after: String,
}

impl Query {
    /// Words are separated by spaces; `"…"` keeps a phrase together.
    pub fn parse(text: &str, field: Option<Field>) -> Option<Self> {
        let mut terms = Vec::new();
        for (index, part) in text.split('"').enumerate() {
            if index % 2 == 1 {
                terms.push(part.trim());
            } else {
                terms.extend(part.split_whitespace());
            }
        }
        let terms: Vec<Regex> = terms
            .into_iter()
            .filter(|term| !term.is_empty())
            .filter_map(|term| {
                RegexBuilder::new(&regex::escape(term))
                    .case_insensitive(true)
                    .build()
                    .ok()
            })
            .collect();
        (!terms.is_empty()).then_some(Self { terms, field })
    }

    pub fn matches_title(&self, title: &str) -> bool {
        self.terms
            .iter()
            .all(|term| term.is_match(title.as_bytes()))
    }

    /// Matching items in order, with the number of matches and the position of
    /// the first.
    pub fn items(&self, text: &Text) -> Vec<Hit> {
        let mut hits: Vec<Hit> = Vec::new();
        for found in self.terms[0].find_iter(text.bytes()) {
            let piece = match hits.last() {
                Some(last) if text.piece_at(found.start()) == last.piece => last.piece,
                _ => text.piece_at(found.start()),
            };
            match hits.last_mut() {
                Some(last) if last.piece == piece => last.count += 1,
                _ => hits.push(Hit {
                    piece,
                    count: 1,
                    start: found.start(),
                    end: found.end(),
                }),
            }
        }
        hits.retain(|hit| {
            self.field
                .is_none_or(|field| text.piece(hit.piece).field == field)
        });
        for term in &self.terms[1..] {
            if hits.is_empty() {
                break;
            }
            let pieces: HashSet<usize> = term
                .find_iter(text.bytes())
                .map(|found| text.piece_at(found.start()))
                .collect();
            hits.retain(|hit| pieces.contains(&hit.piece));
        }
        hits
    }

    /// Add the matches of one thread to those of its session.
    pub fn collect(&self, thread: &str, text: &Text, found: &mut Found) {
        let mut hits = self.items(text);
        found.count += hits.iter().map(|hit| hit.count).sum::<u32>();
        hits.sort_by_key(|hit| text.piece(hit.piece).field as u8);
        found.matches.extend(hits.iter().take(SHOWN).map(|hit| {
            let piece = text.piece(hit.piece);
            let (start, content) = text.slice(hit.piece);
            let (from, to) = (hit.start - start, hit.end - start);
            Match {
                thread: thread.to_owned(),
                item: piece.item,
                field: piece.field,
                before: tail(&content[..from]),
                hit: content[from..to].to_owned(),
                after: head(&content[to..]),
            }
        }));
    }
}

pub struct Hit {
    pub piece: usize,
    pub count: u32,
    start: usize,
    end: usize,
}

impl Found {
    /// Conversation matches come before matches in reasoning and tool output.
    pub fn finish(&mut self) {
        self.matches.sort_by_key(|found| found.field as u8);
        self.matches.truncate(SHOWN);
    }

    pub fn is_empty(&self) -> bool {
        !self.in_title && self.count == 0
    }

    /// Sort key: title, then conversation, then work.
    pub fn rank(&self) -> u8 {
        match self.matches.first() {
            _ if self.in_title => 0,
            Some(found) if found.field != Field::Work => 1,
            _ => 2,
        }
    }
}

fn head(text: &str) -> String {
    let line = one_line(hh_core::text::clip(text, CONTEXT * 8), CONTEXT);
    if text.starts_with(char::is_whitespace) {
        format!(" {line}")
    } else {
        line
    }
}

fn tail(text: &str) -> String {
    let start = text
        .char_indices()
        .rev()
        .take(CONTEXT)
        .last()
        .map_or(0, |(at, _)| at);
    let line = one_line(&text[start..], CONTEXT);
    let start = if start > 0 { "…" } else { "" };
    let end = if text.ends_with(char::is_whitespace) {
        " "
    } else {
        ""
    };
    format!("{start}{line}{end}")
}

#[cfg(test)]
mod tests {
    use hh_core::Body;
    use hh_core::Head;
    use hh_core::Item;
    use hh_core::Prompt;
    use hh_core::Transcript;

    use super::*;
    use crate::index::Index;

    fn search(query: &str, field: Option<Field>) -> Found {
        let item = |body| Item {
            at: None,
            spans: Vec::new(),
            superseded: false,
            body,
        };
        let prompt = Prompt {
            text: "请同步上游 Main 分支".into(),
            ..Prompt::default()
        };
        let transcript = Transcript {
            head: Head::default(),
            items: vec![
                item(Body::Thinking {
                    text: "main is behind".into(),
                    ms: None,
                }),
                item(Body::Prompt(prompt)),
                item(Body::Reply {
                    text: "同步完成。main main".into(),
                }),
            ],
        };
        let folder = tempfile::tempdir().unwrap();
        let index = Index::open(folder.path());
        index
            .put("a", 1, hh_core::Summary::of(&transcript), &transcript)
            .unwrap();
        let mut found = Found::default();
        let query = Query::parse(query, field).unwrap();
        query.collect("a", &index.text("a").unwrap(), &mut found);
        found.finish();
        found
    }

    #[test]
    fn finds_words_of_any_length_and_case() {
        let found = search("同步", None);
        assert_eq!((found.count, found.matches[0].item), (2, 1));
        assert_eq!(found.matches[0].before, "请");
        assert_eq!(found.matches[0].after, "上游 Main 分支");
        assert_eq!(search("MAIN", None).count, 4);
    }

    #[test]
    fn needs_all_words_in_one_item() {
        let found = search("同步 main", None);
        assert_eq!(
            found
                .matches
                .iter()
                .map(|found| found.item)
                .collect::<Vec<_>>(),
            [1, 2]
        );
        assert_eq!(search("behind 同步", None).count, 0);
        assert_eq!(search("\"is behind\"", None).count, 1);
    }

    #[test]
    fn limits_the_field() {
        assert_eq!(search("main", Some(Field::Reply)).count, 2);
        assert_eq!(search("main", Some(Field::Work)).matches[0].item, 0);
    }

    #[test]
    fn ignores_empty_queries() {
        assert!(Query::parse("  \"\" ", None).is_none());
    }
}
