//! The gateway's wire-neutral model of a conversation turn.
//!
//! Every wire format the gateway speaks has a codec (see [`crate::wire`])
//! that decodes its requests, responses and streams into these types and
//! encodes them back out. A request in one format reaches an upstream that
//! speaks another in one hop: decode, then encode.

use std::collections::BTreeMap;

use serde_json::Value;

/// A model request: the conversation so far and how to continue it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Request {
    pub model: String,
    /// System prompts, in order: Anthropic's `system`, OpenAI's `system` and
    /// `developer` messages, Responses `instructions`.
    pub system: Vec<Part>,
    pub messages: Vec<Message>,
    pub tools: Vec<Tool>,
    pub tool_choice: Option<ToolChoice>,
    pub max_tokens: Option<u64>,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub stop: Vec<String>,
    pub reasoning: Option<Reasoning>,
    pub stream: bool,
    pub parallel_tool_calls: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reasoning {
    /// OpenAI's effort level (`none` ... `max`), Anthropic's
    /// `output_config.effort`.
    pub effort: Option<String>,
    /// Anthropic's thinking budget, when the client set one.
    pub budget: Option<u64>,
    /// The client asked for a summary of the reasoning.
    pub summary: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub role: Role,
    pub parts: Vec<Part>,
}

impl Message {
    pub fn new(role: Role, parts: Vec<Part>) -> Self {
        Self { role, parts }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    /// `cache` marks a prompt-cache breakpoint after this text.
    Text {
        text: String,
        cache: bool,
    },
    Image(Image),
    ToolCall(ToolCall),
    ToolResult {
        call_id: String,
        content: Vec<Part>,
        is_error: bool,
    },
    Reasoning {
        text: String,
        carrier: Option<Carrier>,
    },
}

impl Part {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text {
            text: text.into(),
            cache: false,
        }
    }

    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text { text, .. } => Some(text),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Image {
    Base64 { media_type: String, data: String },
    Url(String),
}

impl Image {
    /// Reads a URL, taking a `data:<type>;base64,<data>` one apart.
    pub fn from_url(url: &str) -> Self {
        url.strip_prefix("data:")
            .and_then(|rest| rest.split_once(";base64,"))
            .map_or_else(
                || Self::Url(url.to_string()),
                |(media_type, data)| Self::Base64 {
                    media_type: media_type.to_string(),
                    data: data.to_string(),
                },
            )
    }

    /// The image as a URL, base64 data as a `data:` URL.
    pub fn url(&self) -> String {
        match self {
            Self::Base64 { media_type, data } => format!("data:{media_type};base64,{data}"),
            Self::Url(url) => url.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub kind: CallKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CallKind {
    /// JSON arguments, as a string.
    Function { arguments: String },
    /// Freeform text input (OpenAI `custom` tools).
    Custom { input: String },
    /// OpenAI's built-in `local_shell` tool.
    LocalShell {
        command: Value,
        workdir: Value,
        timeout_ms: Value,
    },
}

impl CallKind {
    /// The call `tag` announced, from the input its
    /// [`Event::ToolArgsDelta`]s added up to.
    pub fn from_input(tag: CallKindTag, input: String) -> Self {
        match tag {
            CallKindTag::Function => Self::Function { arguments: input },
            CallKindTag::Custom => Self::Custom { input },
            CallKindTag::LocalShell => {
                let v: Value = serde_json::from_str(&input).unwrap_or_default();
                Self::LocalShell {
                    command: v["command"].clone(),
                    workdir: v["workdir"].clone(),
                    timeout_ms: v["timeout_ms"].clone(),
                }
            }
        }
    }
}

/// Opaque reasoning state a vendor hands out and wants back verbatim on the
/// next request, so a model can pick up its reasoning across tool calls.
#[derive(Clone, Debug, PartialEq)]
pub enum Carrier {
    AnthropicSignature(String),
    AnthropicRedacted(String),
    OpenAiEncrypted { id: String, content: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tool {
    pub name: String,
    pub description: String,
    /// The JSON schema of a function tool's arguments.
    pub schema: Value,
    pub kind: ToolKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ToolKind {
    Function,
    /// Takes freeform text, optionally following a grammar (`format`).
    Custom {
        format: Option<Value>,
    },
    LocalShell,
    /// A search the upstream runs itself.
    WebSearch,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ToolChoice {
    Auto,
    /// Some tool must be called.
    Any,
    None,
    Tool(String),
}

/// A complete, non-streamed answer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Response {
    pub id: String,
    pub model: String,
    pub parts: Vec<Part>,
    pub stop: Stop,
    pub usage: Usage,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stop {
    #[default]
    EndTurn,
    ToolUse,
    MaxTokens,
    Sequence,
    Refusal,
}

/// Token counts. `input` counts every prompt token, cached or not, as
/// OpenAI does; `cache_read` and `cache_write` are the parts of it served
/// from or written to the cache.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub reasoning: u64,
}

/// What a streamed part is, announced when it starts.
#[derive(Clone, Debug, PartialEq)]
pub enum PartKind {
    Text,
    Reasoning,
    /// The call's input arrives in [`Event::ToolArgsDelta`]s: JSON arguments
    /// for a function, raw text for a custom tool, and for a local shell
    /// call a JSON object of `command`, `workdir` and `timeout_ms`.
    ToolCall {
        id: String,
        name: String,
        kind: CallKindTag,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallKindTag {
    Function,
    Custom,
    LocalShell,
}

/// One step of a streamed answer. Decoders emit `Start` first and end with
/// `Stop` (after the final `Usage`) or `Error`; parts are numbered by
/// `index` and closed with `PartStop`.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Start { id: String, model: String },
    PartStart { index: usize, kind: PartKind },
    TextDelta { index: usize, text: String },
    ReasoningDelta { index: usize, text: String },
    Carrier { index: usize, carrier: Carrier },
    ToolArgsDelta { index: usize, delta: String },
    PartStop { index: usize },
    Usage(Usage),
    Stop(Stop),
    Error { status: u16, message: String },
}

/// Gathers a stream's parts into complete ones, in order.
#[derive(Default)]
pub struct Collector {
    parts: BTreeMap<usize, (PartKind, String, Option<Carrier>)>,
}

impl Collector {
    /// Adds what `event` says about a part; other events pass by.
    pub fn push(&mut self, event: &Event) {
        match event {
            Event::PartStart { index, kind } => {
                self.parts
                    .insert(*index, (kind.clone(), String::new(), None));
            }
            // Each delta goes only to a part of its own kind: one that
            // names another part's index is dropped, as it would otherwise
            // spoil a call's arguments.
            Event::TextDelta { index, text: delta } => {
                if let Some((PartKind::Text, text, _)) = self.parts.get_mut(index) {
                    text.push_str(delta);
                }
            }
            Event::ReasoningDelta { index, text: delta } => {
                if let Some((PartKind::Reasoning, text, _)) = self.parts.get_mut(index) {
                    text.push_str(delta);
                }
            }
            Event::ToolArgsDelta { index, delta } => {
                if let Some((PartKind::ToolCall { .. }, text, _)) = self.parts.get_mut(index) {
                    text.push_str(delta);
                }
            }
            Event::Carrier { index, carrier } => {
                if let Some((PartKind::Reasoning, _, slot)) = self.parts.get_mut(index) {
                    *slot = Some(carrier.clone());
                }
            }
            Event::Start { .. }
            | Event::PartStop { .. }
            | Event::Usage(_)
            | Event::Stop(_)
            | Event::Error { .. } => {}
        }
    }

    /// Whether no part has started yet.
    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    pub fn finish(self) -> Vec<Part> {
        self.parts
            .into_values()
            .map(|(kind, text, carrier)| match kind {
                PartKind::Text => Part::text(text),
                PartKind::Reasoning => Part::Reasoning { text, carrier },
                PartKind::ToolCall { id, name, kind } => Part::ToolCall(ToolCall {
                    id,
                    name,
                    kind: CallKind::from_input(kind, text),
                }),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A delta that names a part of another kind leaves that part alone.
    #[test]
    fn deltas_go_only_to_parts_of_their_kind() {
        let mut parts = Collector::default();
        let call = PartKind::ToolCall {
            id: "c1".into(),
            name: "read".into(),
            kind: CallKindTag::Function,
        };
        let events = [
            Event::PartStart {
                index: 0,
                kind: PartKind::Text,
            },
            Event::PartStart {
                index: 1,
                kind: call,
            },
            Event::TextDelta {
                index: 0,
                text: "Reading".into(),
            },
            Event::ToolArgsDelta {
                index: 1,
                delta: r#"{"path":"a"}"#.into(),
            },
            Event::TextDelta {
                index: 1,
                text: " stray".into(),
            },
            Event::ReasoningDelta {
                index: 1,
                text: " stray".into(),
            },
            Event::ToolArgsDelta {
                index: 0,
                delta: "{}".into(),
            },
        ];
        for event in &events {
            parts.push(event);
        }
        assert_eq!(
            parts.finish(),
            [
                Part::text("Reading"),
                Part::ToolCall(ToolCall {
                    id: "c1".into(),
                    name: "read".into(),
                    kind: CallKind::from_input(CallKindTag::Function, r#"{"path":"a"}"#.into()),
                }),
            ]
        );
    }
}
