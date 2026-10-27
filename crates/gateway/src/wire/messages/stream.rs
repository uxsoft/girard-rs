//! Anthropic Messages streams: numbered content blocks between
//! `message_start` and `message_stop`.

use std::collections::{BTreeSet, HashMap};

use bytes::Bytes;
use serde_json::{Value, json};

use super::{error_status, read_usage, stop_from, stop_reason, usage_json};
use crate::{
    error_type,
    ir::{CallKind, CallKindTag, Carrier, Event, PartKind, Stop, Usage},
    wire::{
        ClientContext, call_input, carrier_from_signature, carrier_to_signature, new_id, sse,
        truncated,
    },
};

/// Anthropic events → IR events. Block indices become part indices.
#[derive(Default)]
pub(super) struct Decoder {
    /// Blocks that became parts; others (server tool use...) are skipped.
    parts: BTreeSet<usize>,
    stop: Stop,
    usage: Usage,
}

impl Decoder {
    fn finish(&mut self, out: &mut Vec<Event>) {
        for index in std::mem::take(&mut self.parts) {
            out.push(Event::PartStop { index });
        }
        out.push(Event::Usage(self.usage));
        out.push(Event::Stop(self.stop));
    }
}

impl crate::wire::Decoder for Decoder {
    fn data(&mut self, data: &str, out: &mut Vec<Event>) -> bool {
        let Ok(event) = serde_json::from_str::<Value>(data) else {
            return false;
        };
        let index = event["index"].as_u64().unwrap_or(0) as usize;
        let str_of = |v: &Value| v.as_str().unwrap_or_default().to_string();
        match event["type"].as_str() {
            Some("message_start") => {
                let msg = &event["message"];
                read_usage(&msg["usage"], &mut self.usage);
                out.push(Event::Start {
                    id: str_of(&msg["id"]),
                    model: str_of(&msg["model"]),
                });
            }
            Some("content_block_start") => {
                let block = &event["content_block"];
                let kind = match block["type"].as_str() {
                    Some("text") => PartKind::Text,
                    Some("thinking" | "redacted_thinking") => PartKind::Reasoning,
                    Some("tool_use") => PartKind::ToolCall {
                        id: str_of(&block["id"]),
                        name: str_of(&block["name"]),
                        kind: CallKindTag::Function,
                    },
                    _ => return false,
                };
                self.parts.insert(index);
                out.push(Event::PartStart { index, kind });
                if let Some(text) = block["text"].as_str().filter(|t| !t.is_empty()) {
                    out.push(Event::TextDelta {
                        index,
                        text: text.into(),
                    });
                }
                if block["type"] == "redacted_thinking" {
                    out.push(Event::Carrier {
                        index,
                        carrier: Carrier::AnthropicRedacted(str_of(&block["data"])),
                    });
                }
            }
            Some("content_block_delta") if self.parts.contains(&index) => {
                let delta = &event["delta"];
                match delta["type"].as_str() {
                    Some("text_delta") => out.push(Event::TextDelta {
                        index,
                        text: str_of(&delta["text"]),
                    }),
                    Some("thinking_delta") => out.push(Event::ReasoningDelta {
                        index,
                        text: str_of(&delta["thinking"]),
                    }),
                    Some("signature_delta") => {
                        if let Some(carrier) = carrier_from_signature(&str_of(&delta["signature"]))
                        {
                            out.push(Event::Carrier { index, carrier });
                        }
                    }
                    Some("input_json_delta") => out.push(Event::ToolArgsDelta {
                        index,
                        delta: str_of(&delta["partial_json"]),
                    }),
                    _ => {}
                }
            }
            Some("content_block_stop") => {
                if self.parts.remove(&index) {
                    out.push(Event::PartStop { index });
                }
            }
            Some("message_delta") => {
                if let Some(reason) = event["delta"]["stop_reason"].as_str() {
                    self.stop = stop_from(Some(reason));
                }
                read_usage(&event["usage"], &mut self.usage);
            }
            Some("message_stop") => {
                self.finish(out);
                return true;
            }
            Some("error") => {
                let err = &event["error"];
                out.push(Event::Error {
                    status: error_status(err["type"].as_str()),
                    message: str_of(&err["message"]),
                });
                return true;
            }
            _ => {}
        }
        false
    }

    fn end(&mut self, out: &mut Vec<Event>) {
        out.push(truncated());
    }
}

/// Reasoning held until its part ends: only then is it known whether it
/// carries a signature, without which Anthropic clients can't send it back.
#[derive(Default)]
struct Thought {
    text: String,
    carrier: Option<Carrier>,
}

/// A tool call whose input isn't streamed as JSON (custom, local shell).
struct HeldCall {
    block: usize,
    kind: CallKindTag,
    input: String,
}

/// IR events → Anthropic events.
pub(super) struct Encoder {
    ctx: ClientContext,
    started: bool,
    next_block: usize,
    /// Part index → block index, for blocks open on the client.
    open: HashMap<usize, usize>,
    thoughts: HashMap<usize, Thought>,
    held: HashMap<usize, HeldCall>,
    usage: Usage,
}

impl Encoder {
    pub(super) fn new(ctx: ClientContext) -> Self {
        Self {
            ctx,
            started: false,
            next_block: 0,
            open: HashMap::new(),
            thoughts: HashMap::new(),
            held: HashMap::new(),
            usage: Usage::default(),
        }
    }

    fn start(&mut self, id: &str, model: &str, out: &mut Vec<Bytes>) {
        if self.started {
            return;
        }
        self.started = true;
        let model = if self.ctx.model.is_empty() {
            model
        } else {
            &self.ctx.model
        };
        out.push(sse::event(
            "message_start",
            &json!({"type": "message_start", "message": {
                "id": if id.is_empty() { new_id("msg") } else { id.to_string() },
                "type": "message", "role": "assistant", "model": model,
                "content": [], "stop_reason": null, "stop_sequence": null,
                "usage": {"input_tokens": 0, "output_tokens": 0},
            }}),
        ));
    }

    fn open_block(&mut self, block: Value, out: &mut Vec<Bytes>) -> usize {
        let index = self.next_block;
        self.next_block += 1;
        out.push(sse::event(
            "content_block_start",
            &json!({"type": "content_block_start", "index": index, "content_block": block}),
        ));
        index
    }

    fn delta(index: usize, delta: Value) -> Bytes {
        sse::event(
            "content_block_delta",
            &json!({"type": "content_block_delta", "index": index, "delta": delta}),
        )
    }

    fn close_block(index: usize, out: &mut Vec<Bytes>) {
        out.push(sse::event(
            "content_block_stop",
            &json!({"type": "content_block_stop", "index": index}),
        ));
    }

    fn finish(&mut self, stop: Stop, out: &mut Vec<Bytes>) {
        self.start("", "", out);
        let mut open: Vec<usize> = self.open.drain().map(|(_, block)| block).collect();
        open.sort_unstable();
        for block in open {
            Self::close_block(block, out);
        }
        out.push(sse::event(
            "message_delta",
            &json!({"type": "message_delta",
                    "delta": {"stop_reason": stop_reason(stop), "stop_sequence": null},
                    "usage": usage_json(self.usage)}),
        ));
        out.push(sse::event("message_stop", &json!({"type": "message_stop"})));
    }
}

impl crate::wire::Encoder for Encoder {
    fn event(&mut self, event: Event, out: &mut Vec<Bytes>) -> bool {
        match event {
            Event::Start { id, model } => self.start(&id, &model, out),
            Event::PartStart { index, kind } => {
                self.start("", "", out);
                match kind {
                    PartKind::Text => {
                        let block = self.open_block(json!({"type": "text", "text": ""}), out);
                        self.open.insert(index, block);
                    }
                    PartKind::Reasoning => {
                        self.thoughts.insert(index, Thought::default());
                    }
                    PartKind::ToolCall { id, name, kind } => {
                        let block = self.open_block(
                            json!({"type": "tool_use", "id": id, "name": name, "input": {}}),
                            out,
                        );
                        self.open.insert(index, block);
                        if kind != CallKindTag::Function {
                            self.held.insert(
                                index,
                                HeldCall {
                                    block,
                                    kind,
                                    input: String::new(),
                                },
                            );
                        }
                    }
                }
            }
            Event::TextDelta { index, text } => {
                if let Some(block) = self.open.get(&index) {
                    out.push(Self::delta(
                        *block,
                        json!({"type": "text_delta", "text": text}),
                    ));
                }
            }
            Event::ReasoningDelta { index, text } => {
                if let Some(thought) = self.thoughts.get_mut(&index) {
                    thought.text.push_str(&text);
                }
            }
            Event::Carrier { index, carrier } => {
                if let Some(thought) = self.thoughts.get_mut(&index) {
                    thought.carrier = Some(carrier);
                }
            }
            Event::ToolArgsDelta { index, delta } => {
                if let Some(held) = self.held.get_mut(&index) {
                    held.input.push_str(&delta);
                } else if let Some(block) = self.open.get(&index) {
                    out.push(Self::delta(
                        *block,
                        json!({"type": "input_json_delta", "partial_json": delta}),
                    ));
                }
            }
            Event::PartStop { index } => {
                if let Some(thought) = self.thoughts.remove(&index) {
                    let block = match thought.carrier {
                        Some(Carrier::AnthropicRedacted(data)) => {
                            json!({"type": "redacted_thinking", "data": data})
                        }
                        Some(carrier) => {
                            let block =
                                self.open_block(json!({"type": "thinking", "thinking": ""}), out);
                            out.push(Self::delta(
                                block,
                                json!({"type": "thinking_delta", "thinking": thought.text}),
                            ));
                            out.push(Self::delta(
                                block,
                                json!({"type": "signature_delta",
                                       "signature": carrier_to_signature(&carrier)}),
                            ));
                            Self::close_block(block, out);
                            return false;
                        }
                        None => return false,
                    };
                    let block = self.open_block(block, out);
                    Self::close_block(block, out);
                    return false;
                }
                if let Some(held) = self.held.remove(&index) {
                    let kind = match held.kind {
                        CallKindTag::Custom => CallKind::Custom { input: held.input },
                        _ => {
                            let v: Value =
                                serde_json::from_str(&held.input).unwrap_or_else(|_| json!({}));
                            CallKind::LocalShell {
                                command: v["command"].clone(),
                                workdir: v["workdir"].clone(),
                                timeout_ms: v["timeout_ms"].clone(),
                            }
                        }
                    };
                    out.push(Self::delta(
                        held.block,
                        json!({"type": "input_json_delta",
                               "partial_json": call_input(&kind).to_string()}),
                    ));
                }
                if let Some(block) = self.open.remove(&index) {
                    Self::close_block(block, out);
                }
            }
            Event::Usage(usage) => self.usage = usage,
            Event::Stop(stop) => {
                self.finish(stop, out);
                return true;
            }
            Event::Error { status, message } => {
                out.push(sse::event(
                    "error",
                    &json!({"type": "error",
                            "error": {"type": error_type(status), "message": message}}),
                ));
                return true;
            }
        }
        false
    }

    fn end(&mut self, out: &mut Vec<Bytes>) {
        self.finish(Stop::EndTurn, out);
    }
}
