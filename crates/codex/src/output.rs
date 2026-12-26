use hh_core::ToolStatus;
use hh_core::text::SEARCH_LIMIT;
use serde::Deserialize;
use serde_json::Value;

use crate::tools::append;
use crate::tools::first;
use crate::tools::status;

#[derive(Default)]
pub(crate) struct Output {
    pub id: String,
    pub status: ToolStatus,
    pub ms: Option<u64>,
    pub child: Option<String>,
    pub text: Option<String>,
}

pub(crate) fn parts(v: &Value) -> impl Iterator<Item = &str> {
    v.as_str().into_iter().chain(
        v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|part| part.as_str().or_else(|| part["text"].as_str())),
    )
}

pub(crate) fn result(v: &Value, search: bool) -> Output {
    let mut output = Output {
        id: first(v, &["call_id", "id"]).unwrap_or_default().into(),
        status: ToolStatus::Ok,
        text: search.then(String::new),
        ..Output::default()
    };
    if v["is_error"] == true || status(v) == ToolStatus::Error {
        output.status = ToolStatus::Error
    }
    let val = &v["output"];
    if val.is_object() {
        output.structured(val);
        if search {
            output.add(&val.to_string())
        }
    }
    for s in parts(val) {
        output.part(s)
    }
    output
}

// Code-mode output can include several base64 images alongside short text
// parts.
pub(crate) fn code_output(raw: &str, search: bool) -> Option<Output> {
    #[derive(Deserialize)]
    struct Part<'a> {
        #[serde(borrow)]
        text: Option<&'a serde_json::value::RawValue>,
    }
    #[derive(Deserialize)]
    struct CodeOutput<'a> {
        call_id: &'a str,
        #[serde(borrow)]
        output: Vec<Part<'a>>,
    }
    let row = serde_json::from_str::<CodeOutput>(raw).ok()?;
    let mut out = Output {
        id: row.call_id.into(),
        status: ToolStatus::Ok,
        text: search.then(String::new),
        ..Output::default()
    };
    for part in row.output {
        if let Some(text) = part.text
            && let Ok(s) = serde_json::from_str::<String>(text.get())
        {
            out.part(&s);
        }
    }
    Some(out)
}

impl Output {
    fn part(&mut self, s: &str) {
        if s.starts_with('{')
            && let Ok(value) = serde_json::from_str::<Value>(s)
        {
            self.structured(&value);
            self.add(value["output"].as_str().unwrap_or(s));
        } else {
            self.add(s);
            let mut lines = s.lines().take(7);
            if s.starts_with("exec command rejected")
                || s.starts_with("exec_command rejected")
                || s.starts_with("Command rejected")
                || s.starts_with("rejected by user")
                || s.starts_with("user rejected")
                || s.starts_with("approval denied")
            {
                self.status = ToolStatus::Denied;
            } else if s.starts_with("failed")
                || s.starts_with("exec_command failed")
                || s.starts_with("error:")
                || s.starts_with("Error:")
                || s.starts_with("apply_patch verification failed")
                || s.starts_with("aborted by user")
                || s.starts_with("tool call error")
                || s.starts_with("Script failed")
            {
                self.status = ToolStatus::Error;
            }
            for line in &mut lines {
                if line == "Output:" {
                    break;
                }
                if let Some(code) = line
                    .strip_prefix("Process exited with code ")
                    .or_else(|| line.strip_prefix("Exit code: "))
                    && code.trim().parse::<i64>().is_ok_and(|code| code != 0)
                {
                    self.status = ToolStatus::Error
                }
                if let Some(seconds) = line
                    .strip_prefix("Wall time: ")
                    .or_else(|| line.strip_prefix("Wall time "))
                    .or_else(|| line.strip_prefix("Script completed in "))
                    && let Some(ms) = seconds
                        .split_whitespace()
                        .next()
                        .and_then(|x| x.trim_end_matches('s').parse::<f64>().ok())
                {
                    self.ms = Some((ms * 1000.).round() as u64);
                }
            }
        }
    }

    fn structured(&mut self, v: &Value) {
        let meta = v.get("metadata").unwrap_or(v);
        if status(meta) == ToolStatus::Error
            || v["isError"] == true
            || v.get("error").is_some_and(|v| !v.is_null())
        {
            self.status = ToolStatus::Error;
        }
        if let Some(seconds) = meta["duration_seconds"]
            .as_f64()
            .or_else(|| meta["wall_time_seconds"].as_f64())
        {
            self.ms = Some((seconds * 1000.).round() as u64);
        }
        self.child = first(v, &["agent_id", "thread_id"])
            .map(str::to_owned)
            .or_else(|| {
                v["status"]
                    .as_object()
                    .filter(|states| states.len() == 1)?
                    .keys()
                    .next()
                    .cloned()
            });
    }

    fn add(&mut self, s: &str) {
        if let Some(text) = &mut self.text
            && text.len() < SEARCH_LIMIT
        {
            append(text, s);
            text.truncate(text.floor_char_boundary(SEARCH_LIMIT));
        }
    }
}
