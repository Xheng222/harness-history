//! The recipient's copy can be encrypted while the sender's tool arguments are
//! readable.

use std::collections::HashMap;
use std::io::BufRead;
use std::sync::OnceLock;

use hh_core::Result;
use serde::Deserialize;
use serde_json::Value;

use crate::rollout::Segment;
use crate::rollout::Thread;
use crate::rollout::{self};
use crate::tools::string;

#[derive(Hash, PartialEq, Eq, Clone)]
pub(crate) struct Address {
    pub from: String,
    pub to: String,
    pub task: bool,
}

#[derive(Default)]
pub(crate) struct Mailbox {
    senders: HashMap<String, Sender>,
    pub labels: HashMap<String, String>,
}

struct Sender {
    segments: Vec<Segment>,
    skip: u64,
    messages: OnceLock<HashMap<(String, bool), Vec<String>>>,
}

impl Mailbox {
    pub fn register(&mut self, path: String, thread: &Thread) {
        self.senders.insert(
            path,
            Sender {
                segments: thread.segments.clone(),
                skip: thread.skip,
                messages: OnceLock::new(),
            },
        );
    }

    pub fn messages(&self, address: &Address) -> Option<&[String]> {
        let sender = self.senders.get(&address.from)?;
        let sent = sender
            .messages
            .get_or_init(|| sender.read().unwrap_or_default());
        sent.get(&(address.to.clone(), address.task))
            .map(Vec::as_slice)
    }
}

impl Sender {
    fn read(&self) -> Result<HashMap<(String, bool), Vec<String>>> {
        #[derive(Deserialize)]
        struct Row {
            ordinal: Option<u64>,
            payload: Value,
        }
        let mut messages = HashMap::<_, Vec<_>>::new();
        let mut calls = HashMap::new();
        let mut line = Vec::new();
        for segment in &self.segments {
            let mut reader = rollout::reader(&segment.path)?;
            loop {
                line.clear();
                if reader.read_until(b'\n', &mut line)? == 0 {
                    break;
                }
                let prefix = &line[..line.len().min(512)];
                if ![
                    b"\"spawn_agent\"".as_slice(),
                    b"\"followup_task\"",
                    b"\"send_message\"",
                    b"\"SubAgentActivity\"",
                ]
                .iter()
                .any(|needle| memchr::memmem::find(prefix, needle).is_some())
                {
                    continue;
                }
                let Ok(row) = serde_json::from_slice::<Row>(&line) else {
                    continue;
                };
                if row.ordinal.is_some_and(|o| o < self.skip) {
                    continue;
                }
                let v = row.payload;
                match string(&v, "type") {
                    "function_call"
                        if matches!(
                            string(&v, "name"),
                            "spawn_agent" | "followup_task" | "send_message"
                        ) =>
                    {
                        if let Some(text) = crate::tools::arguments(&v)["message"].as_str() {
                            calls.insert(
                                string(&v, "call_id").to_owned(),
                                (v["name"] != "send_message", text.to_owned()),
                            );
                        }
                    }
                    "item_completed" if v["item"]["type"] == "SubAgentActivity" => {
                        let item = &v["item"];
                        if let Some((task, text)) = calls.remove(string(item, "id")) {
                            messages
                                .entry((string(item, "agent_path").to_owned(), task))
                                .or_default()
                                .push(text);
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(messages)
    }
}
