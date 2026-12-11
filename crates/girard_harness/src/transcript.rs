//! The conversation as a file the model can edit: `transcript.json`, the
//! message array in its own API's format. Before each request the harness
//! writes the history there; after each tool round it reads the file back,
//! and an edit the model made (dropping stale output, condensing a finished
//! subtask, adding a picture to look at) becomes the history the next
//! request sends. An edit that doesn't make a valid conversation is undone,
//! and the model is told why.

use std::{
    collections::HashSet,
    hash::{Hash as _, Hasher as _},
    path::{Path, PathBuf},
};

use agent_core::WireApi;
use anyhow::{Context as _, Result, bail};
use model_gateway::{codec, ir};
use serde_json::{Value, json};

/// The field of a request body that holds its messages.
fn field(wire: WireApi) -> &'static str {
    match wire {
        WireApi::Responses => "input",
        WireApi::Messages | WireApi::ChatCompletions => "messages",
    }
}

/// How a picture goes in a message on `wire`, for the system prompt.
pub fn image_part(wire: WireApi) -> &'static str {
    match wire {
        WireApi::Messages => {
            r#"{"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "<base64>"}}"#
        }
        WireApi::Responses => {
            r#"{"type": "input_image", "image_url": "data:image/png;base64,<base64>"}"#
        }
        WireApi::ChatCompletions => {
            r#"{"type": "image_url", "image_url": {"url": "data:image/png;base64,<base64>"}}"#
        }
    }
}

/// The API format's name, for the system prompt.
pub fn format_name(wire: WireApi) -> &'static str {
    match wire {
        WireApi::Messages => "Anthropic Messages",
        WireApi::Responses => "OpenAI Responses `input`",
        WireApi::ChatCompletions => "OpenAI Chat Completions",
    }
}

/// `messages` as `wire`'s JSON message array.
pub fn encode(wire: WireApi, messages: &[ir::Message]) -> Value {
    let req = ir::Request {
        model: "transcript".into(),
        messages: messages.to_vec(),
        ..Default::default()
    };
    let mut body = codec(wire).encode_request(&req);
    let mut array = body[field(wire)].take();
    strip_cache_marks(&mut array);
    array
}

/// `wire`'s JSON message array as messages.
pub fn decode(wire: WireApi, array: &Value) -> Result<Vec<ir::Message>> {
    if !array.is_array() {
        bail!("the transcript must be a JSON array of messages");
    }
    let mut body = json!({"model": "transcript", "max_tokens": 1});
    body[field(wire)] = array.clone();
    let (req, _) = codec(wire)
        .decode_request(&body)
        .context("the transcript isn't a valid message array")?;
    // Chat Completions and Responses carry system messages in the array;
    // the harness writes its own.
    Ok(req.messages)
}

/// The gateway marks cache breakpoints on what it encodes; they would read
/// back as marks the harness never set.
fn strip_cache_marks(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.remove("cache_control");
            map.values_mut().for_each(strip_cache_marks);
        }
        Value::Array(items) => items.iter_mut().for_each(strip_cache_marks),
        _ => {}
    }
}

/// Why `messages` can't be sent as a conversation, if they can't.
pub fn validate(messages: &[ir::Message]) -> Result<()> {
    let Some(first) = messages.first() else {
        bail!("the transcript is empty");
    };
    if first.role != ir::Role::User {
        bail!("the transcript must start with a user message");
    }
    if messages.last().map(|m| m.role) != Some(ir::Role::User) {
        bail!("the transcript must end with a user message");
    }
    let mut answered: HashSet<&str> = HashSet::new();
    for (i, m) in messages.iter().enumerate() {
        if m.parts.is_empty() {
            bail!("message {i} is empty");
        }
        if m.role != ir::Role::Assistant {
            continue;
        }
        let calls: Vec<&str> = m
            .parts
            .iter()
            .filter_map(|p| match p {
                ir::Part::ToolCall(c) => Some(c.id.as_str()),
                _ => None,
            })
            .collect();
        if calls.is_empty() {
            continue;
        }
        let results: HashSet<&str> = messages
            .get(i + 1)
            .filter(|next| next.role == ir::Role::User)
            .into_iter()
            .flat_map(|next| &next.parts)
            .filter_map(|p| match p {
                ir::Part::ToolResult { call_id, .. } => Some(call_id.as_str()),
                _ => None,
            })
            .collect();
        for call in calls {
            if !results.contains(call) {
                bail!("tool call {call} in message {i} has no result in the next message");
            }
            answered.insert(call);
        }
    }
    for (i, m) in messages.iter().enumerate() {
        for p in &m.parts {
            if let ir::Part::ToolResult { call_id, .. } = p
                && !answered.contains(call_id.as_str())
            {
                bail!("the tool result for {call_id} in message {i} answers no call");
            }
        }
    }
    Ok(())
}

/// The transcript file of a session.
pub struct Transcript {
    pub path: PathBuf,
    pub wire: WireApi,
    /// The bytes last written, to tell an edit from the harness's own.
    written: Option<u64>,
}

fn hash(bytes: &[u8]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

/// What reading the transcript back found.
#[derive(Debug, PartialEq)]
pub enum ReadBack {
    Unchanged,
    /// The model edited it into these messages.
    Edited(Vec<ir::Message>),
    /// The model's edit was undone, for this reason.
    Reverted(String),
}

impl Transcript {
    pub fn new(path: PathBuf, wire: WireApi) -> Self {
        Self {
            path,
            wire,
            written: None,
        }
    }

    pub fn write(&mut self, messages: &[ir::Message]) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(&encode(self.wire, messages))?;
        write_atomic(&self.path, &bytes)?;
        self.written = Some(hash(&bytes));
        Ok(())
    }

    /// Reads the file back after a tool round. `current` is what was
    /// written; a reverted edit writes it again.
    pub fn read_back(&mut self, current: &[ir::Message]) -> ReadBack {
        let Some(written) = self.written else {
            return ReadBack::Unchanged;
        };
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(e) => return self.revert(current, format!("it can't be read ({e})")),
        };
        if hash(&bytes) == written {
            return ReadBack::Unchanged;
        }
        let parsed = serde_json::from_slice::<Value>(&bytes)
            .context("it is not valid JSON")
            .and_then(|array| decode(self.wire, &array))
            .and_then(|messages| validate(&messages).map(|()| messages));
        match parsed {
            Ok(messages) => {
                self.written = Some(hash(&bytes));
                ReadBack::Edited(messages)
            }
            Err(e) => self.revert(current, format!("{e:#}")),
        }
    }

    fn revert(&mut self, current: &[ir::Message], why: String) -> ReadBack {
        if let Err(e) = self.write(current) {
            tracing::warn!("restoring {}: {e:#}", self.path.display());
        }
        ReadBack::Reverted(why)
    }

    /// The messages a saved transcript holds, for resuming.
    pub fn load(path: &Path, wire: WireApi) -> Result<Vec<ir::Message>> {
        let bytes = std::fs::read(path)?;
        decode(wire, &serde_json::from_slice(&bytes)?)
    }
}

/// Writes `bytes` to `path` through a temporary file and a rename.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ir::{CallKind, Message, Part, Role, ToolCall};

    fn conversation() -> Vec<Message> {
        vec![
            Message::new(Role::User, vec![Part::text("list files")]),
            Message::new(
                Role::Assistant,
                vec![
                    Part::text("Looking."),
                    Part::ToolCall(ToolCall {
                        id: "call_1".into(),
                        name: "bash".into(),
                        kind: CallKind::Function {
                            arguments: r#"{"command":"ls"}"#.into(),
                        },
                    }),
                ],
            ),
            Message::new(
                Role::User,
                vec![Part::ToolResult {
                    call_id: "call_1".into(),
                    content: vec![Part::text("a\nb")],
                    is_error: false,
                }],
            ),
        ]
    }

    #[test]
    fn round_trips_on_every_wire() {
        for wire in [
            WireApi::Messages,
            WireApi::Responses,
            WireApi::ChatCompletions,
        ] {
            let messages = conversation();
            let back = decode(wire, &encode(wire, &messages)).unwrap();
            assert_eq!(back.len(), 3, "{wire:?}");
            validate(&back).unwrap();
        }
    }

    #[test]
    fn adopts_valid_edits_and_reverts_broken_ones() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.json");
        let messages = conversation();
        let mut t = Transcript::new(path.clone(), WireApi::Messages);
        t.write(&messages).unwrap();
        assert_eq!(t.read_back(&messages), ReadBack::Unchanged);

        // Condensing the tool output is an edit the next request takes.
        let mut array = encode(WireApi::Messages, &messages);
        array[2]["content"][0]["content"] = json!("2 files");
        std::fs::write(&path, serde_json::to_vec(&array).unwrap()).unwrap();
        let ReadBack::Edited(edited) = t.read_back(&messages) else {
            panic!("edit not adopted");
        };
        assert_eq!(edited.len(), 3);
        assert_eq!(t.read_back(&edited), ReadBack::Unchanged);

        // Dropping a call's result leaves the call unanswered.
        let broken = json!([array[0], array[1]]);
        std::fs::write(&path, serde_json::to_vec(&broken).unwrap()).unwrap();
        let ReadBack::Reverted(why) = t.read_back(&edited) else {
            panic!("broken edit adopted");
        };
        assert!(why.contains("end with a user message"), "{why}");
        // The file holds the history again.
        assert_eq!(Transcript::load(&path, WireApi::Messages).unwrap().len(), 3);

        std::fs::write(&path, b"not json").unwrap();
        assert!(matches!(t.read_back(&edited), ReadBack::Reverted(_)));
    }

    #[test]
    fn validation_requires_answered_calls() {
        let mut messages = conversation();
        messages[2] = Message::new(Role::User, vec![Part::text("no result")]);
        assert!(validate(&messages).is_err());
        assert!(validate(&[]).is_err());
    }
}
