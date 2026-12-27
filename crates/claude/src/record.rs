//! Lines of a thread file. Only fields that end up in a transcript are named;
//! the rest is skipped without allocation.

use std::borrow::Cow;

use hh_core::BlobRef;
use hh_core::Result;
use hh_core::Span;
use hh_core::blob::Blob;
use hh_core::blob::pixel_size;
use serde::Deserialize;
use serde_json::value::RawValue;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Line<'a> {
    #[serde(rename = "type")]
    pub kind: &'a str,
    #[serde(default)]
    pub subtype: Option<&'a str>,
    #[serde(default)]
    pub uuid: Option<&'a str>,
    #[serde(default)]
    pub parent_uuid: Option<&'a str>,
    #[serde(default)]
    pub logical_parent_uuid: Option<&'a str>,
    #[serde(default, borrow)]
    pub forked_from: Option<&'a RawValue>,
    #[serde(default)]
    pub timestamp: Option<&'a str>,
    #[serde(default, borrow)]
    pub message: Option<Message<'a>>,
    #[serde(default, borrow)]
    pub attachment: Option<&'a RawValue>,
    #[serde(default, borrow)]
    pub tool_use_result: Option<&'a RawValue>,
    #[serde(default)]
    pub tool_denial_kind: Option<&'a str>,
    /// Set on text that belongs to a tool call, such as the content of a skill.
    #[serde(default, rename = "sourceToolUseID")]
    pub source_tool_use_id: Option<&'a str>,
    #[serde(default)]
    pub thinking_duration_ms: Option<u64>,
    #[serde(default)]
    pub is_meta: bool,
    #[serde(default)]
    pub is_sidechain: bool,
    #[serde(default)]
    pub is_compact_summary: bool,
    #[serde(default)]
    pub is_api_error_message: bool,
    #[serde(default, borrow)]
    pub origin: Option<Origin<'a>>,
    #[serde(default, borrow)]
    pub error: Option<&'a RawValue>,
    #[serde(default, borrow)]
    pub content: Option<&'a RawValue>,
    #[serde(default)]
    pub compact_metadata: Option<CompactMetadata>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub git_branch: Option<String>,
    #[serde(default)]
    pub version: Option<&'a str>,
    #[serde(default)]
    pub entrypoint: Option<&'a str>,
    #[serde(default)]
    pub custom_title: Option<String>,
    #[serde(default)]
    pub ai_title: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Fork<'a> {
    pub session_id: &'a str,
}

#[derive(Deserialize)]
pub struct Message<'a> {
    #[serde(default)]
    pub id: Option<&'a str>,
    #[serde(default)]
    pub model: Option<&'a str>,
    #[serde(borrow)]
    pub content: &'a RawValue,
    #[serde(default)]
    pub usage: Option<TokenCounts>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct TokenCounts {
    pub input_tokens: Option<u64>,
    pub cache_read_input_tokens: Option<u64>,
    pub cache_creation_input_tokens: Option<u64>,
    pub cache_creation: Option<CacheWrites>,
    pub output_tokens: Option<u64>,
    pub output_tokens_details: Option<OutputDetails>,
    pub speed: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct CacheWrites {
    pub ephemeral_1h_input_tokens: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct OutputDetails {
    pub thinking_tokens: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CompactMetadata {
    pub pre_tokens: Option<u64>,
    pub post_tokens: Option<u64>,
}

/// Who wrote a user message, when it was not the user.
#[derive(Deserialize)]
pub struct Origin<'a> {
    #[serde(default)]
    pub kind: Option<&'a str>,
}

/// A prompt or notification delivered while a turn was running.
#[derive(Deserialize)]
pub struct QueuedCommand<'a> {
    #[serde(borrow)]
    pub prompt: &'a RawValue,
}

/// String that borrows from the line unless it contains escapes.
#[derive(Deserialize)]
#[serde(transparent)]
pub struct Text<'a>(#[serde(borrow)] pub Cow<'a, str>);

pub enum Part<'a> {
    Text(Cow<'a, str>),
    Thinking(Cow<'a, str>),
    ToolUse {
        id: &'a str,
        name: Cow<'a, str>,
        input: &'a RawValue,
    },
    ToolResult {
        call_id: &'a str,
        content: Option<&'a RawValue>,
        is_error: bool,
    },
    Image(ImageSource<'a>),
}

#[derive(Deserialize)]
pub struct ImageSource<'a> {
    #[serde(default)]
    pub media_type: Option<&'a str>,
    #[serde(default)]
    pub data: Option<&'a str>,
}

/// All kinds of parts at once, because a tagged enum cannot hold a `RawValue`.
#[derive(Deserialize)]
struct RawPart<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(default, borrow)]
    text: Option<Text<'a>>,
    #[serde(default, borrow)]
    thinking: Option<Text<'a>>,
    #[serde(default)]
    id: Option<&'a str>,
    #[serde(default, borrow)]
    name: Option<Text<'a>>,
    #[serde(default, borrow)]
    input: Option<&'a RawValue>,
    #[serde(default)]
    tool_use_id: Option<&'a str>,
    #[serde(default, borrow)]
    content: Option<&'a RawValue>,
    #[serde(default)]
    is_error: Option<bool>,
    #[serde(default, borrow)]
    source: Option<ImageSource<'a>>,
}

impl<'a> RawPart<'a> {
    fn known(self) -> Option<Part<'a>> {
        Some(match self.kind {
            "text" => Part::Text(self.text?.0),
            "thinking" => Part::Thinking(self.thinking?.0),
            "tool_use" => Part::ToolUse {
                id: self.id?,
                name: self.name?.0,
                input: self.input?,
            },
            "tool_result" => Part::ToolResult {
                call_id: self.tool_use_id?,
                content: self.content,
                is_error: self.is_error.unwrap_or_default(),
            },
            "image" => Part::Image(self.source?),
            _ => return None,
        })
    }
}

/// Message content is a string or a list of parts.
pub fn parts(content: &RawValue) -> Vec<Part<'_>> {
    let json = content.get();
    if json.starts_with('"') {
        return serde_json::from_str::<Text>(json)
            .map(|text| Part::Text(text.0))
            .into_iter()
            .collect();
    }
    let parts: Vec<&RawValue> = serde_json::from_str(json).unwrap_or_default();
    parts
        .into_iter()
        .filter_map(|part| serde_json::from_str::<RawPart>(part.get()).ok()?.known())
        .collect()
}

/// Joined text parts.
pub fn text(content: &RawValue) -> String {
    let mut out = String::new();
    for part in parts(content) {
        if let Part::Text(text) = part {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&text);
        }
    }
    out
}

/// Images of a message in document order, each with the call whose result
/// contains it.
fn images(content: &RawValue) -> Vec<(Option<&str>, ImageSource<'_>)> {
    let mut found = Vec::new();
    for part in parts(content) {
        match part {
            Part::Image(source) => found.push((None, source)),
            Part::ToolResult {
                call_id,
                content: Some(content),
                ..
            } => found.extend(
                images(content)
                    .into_iter()
                    .map(|(_, source)| (Some(call_id), source)),
            ),
            _ => {}
        }
    }
    found
}

/// Images in the result of `call`, or those outside of any result.
pub fn image_refs(span: Span, content: &RawValue, call: Option<&str>) -> Vec<BlobRef> {
    let images = images(content).into_iter().zip(0..);
    images
        .filter(|((owner, _), _)| *owner == call)
        .map(|((_, image), index)| BlobRef {
            span,
            index,
            media_type: image.media_type.unwrap_or("image/png").to_owned(),
            size: image.data.and_then(pixel_size),
        })
        .collect()
}

pub fn decode_image(content: &RawValue, index: u32) -> Option<Result<Blob>> {
    let (_, image) = images(content).into_iter().nth(index as usize)?;
    let media_type = image.media_type.unwrap_or("image/png");
    Some(Blob::decode(media_type, image.data?))
}
