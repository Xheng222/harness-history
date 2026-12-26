use hh_core::Change;
use hh_core::Delta;
use hh_core::FileDiff;
use hh_core::Hunk;
use serde_json::Value;

fn hunk(header: &str) -> Hunk {
    let mut parts = header.split_whitespace().skip(1);
    let mut start = |sign| {
        parts
            .next()
            .and_then(|s| s.strip_prefix(sign))
            .and_then(|range| range.split(',').next()?.parse().ok())
            .unwrap_or(0)
    };
    Hunk {
        old_start: start('-'),
        new_start: start('+'),
        lines: Vec::new(),
    }
}

fn line(file: &mut FileDiff, text: &str) {
    if text.starts_with("@@") {
        file.hunks.push(hunk(text));
    } else if text.starts_with([' ', '+', '-']) {
        if file.hunks.is_empty() {
            file.hunks.push(hunk(""));
        }
        file.hunks.last_mut().unwrap().lines.push(text.to_owned());
    }
}

pub(crate) fn parse(input: &str) -> Vec<FileDiff> {
    let mut files: Vec<FileDiff> = Vec::new();
    for text in input.lines() {
        let header = [
            ("*** Update File: ", Change::Update),
            ("*** Add File: ", Change::Create),
            ("*** Delete File: ", Change::Delete),
        ]
        .into_iter()
        .find_map(|(prefix, change)| text.strip_prefix(prefix).map(|path| (path, change)));
        if let Some((path, change)) = header {
            files.push(FileDiff {
                path: path.trim().to_owned(),
                change,
                hunks: Vec::new(),
            });
        } else if let Some(file) = files.last_mut() {
            if let Some(to) = text.strip_prefix("*** Move to: ") {
                file.change = Change::Move {
                    to: to.trim().to_owned(),
                };
            } else if text == "*** End Patch" {
                break;
            } else {
                line(file, text);
            }
        }
    }
    files
}

pub(crate) fn changes(value: &Value) -> Vec<FileDiff> {
    value
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(path, v)| {
            let kind = v["type"].as_str()?;
            if kind == "add" || kind == "delete" {
                let content = v["content"].as_str().unwrap_or_default();
                return Some(if kind == "add" {
                    FileDiff::between(path, Change::Create, "", content)
                } else {
                    FileDiff::between(path, Change::Delete, content, "")
                });
            }
            let change = v["move_path"]
                .as_str()
                .map_or(Change::Update, |to| Change::Move { to: to.to_owned() });
            let mut file = FileDiff {
                path: path.clone(),
                change,
                hunks: Vec::new(),
            };
            let diff = v["unified_diff"].as_str().unwrap_or_default();
            for text in diff
                .lines()
                .skip_while(|s| s.starts_with("--- ") || s.starts_with("+++ "))
            {
                line(&mut file, text);
            }
            Some(file)
        })
        .collect()
}

pub(crate) fn summary(files: &[FileDiff]) -> Option<(String, Delta)> {
    let first = files.first()?;
    let mut delta = Delta::default();
    for file in files {
        delta += file.delta();
    }
    let title = if files.len() == 1 {
        first.path.clone()
    } else {
        format!("{} + {} more", first.path, files.len() - 1)
    };
    Some((title, delta))
}
