//! Chat Completions streams: chunks of deltas, ended by `data: [DONE]`.

use std::collections::HashMap;

use bytes::Bytes;
use serde_json::{Value, json};

use super::{finish_reason, read_usage, reasoning_text, stop_from, usage_json};
use crate::{
    error_type,
    ir::{CallKind, CallKindTag, Event, PartKind, Stop, Usage},
    wire::{ClientContext, call_arguments, new_id, sse, truncated},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Open {
    Text,
    Reasoning,
    Tool,
}

/// Chat chunks → IR events. Chat numbers only tool calls; text and
/// reasoning get their own parts, each closed when something else begins.
#[derive(Default)]
pub(super) struct Decoder {
    started: bool,
    open: Option<(usize, Open)>,
    next: usize,
    /// Chat tool-call index → part index.
    tools: Vec<(u64, usize)>,
    finish: Option<Stop>,
    usage: Usage,
}

impl Decoder {
    fn close(&mut self, out: &mut Vec<Event>) {
        if let Some((index, _)) = self.open.take() {
            out.push(Event::PartStop { index });
        }
    }

    /// The open part of `kind`, opening one (and closing any other) first.
    fn ensure(&mut self, kind: Open, out: &mut Vec<Event>) -> usize {
        if let Some((index, open)) = self.open
            && open == kind
        {
            return index;
        }
        self.close(out);
        let index = self.next;
        self.next += 1;
        self.open = Some((index, kind));
        let kind = match kind {
            Open::Text => PartKind::Text,
            _ => PartKind::Reasoning,
        };
        out.push(Event::PartStart { index, kind });
        index
    }

    fn finish(&mut self, out: &mut Vec<Event>) {
        self.close(out);
        out.push(Event::Usage(self.usage));
        out.push(Event::Stop(self.finish.unwrap_or_default()));
    }
}

impl crate::wire::Decoder for Decoder {
    fn data(&mut self, data: &str, out: &mut Vec<Event>) -> bool {
        if data == "[DONE]" {
            self.finish(out);
            return true;
        }
        let Ok(chunk) = serde_json::from_str::<Value>(data) else {
            return false;
        };
        if let Some(err) = chunk.get("error").filter(|e| !e.is_null()) {
            let message = err["message"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| err.to_string());
            out.push(Event::Error {
                status: 500,
                message,
            });
            return true;
        }
        if !self.started {
            self.started = true;
            out.push(Event::Start {
                id: chunk["id"]
                    .as_str()
                    .map_or_else(|| new_id("chatcmpl"), str::to_string),
                model: chunk["model"].as_str().unwrap_or_default().into(),
            });
        }
        read_usage(&chunk["usage"], &mut self.usage);
        let Some(choice) = chunk["choices"].get(0) else {
            return false;
        };
        let delta = &choice["delta"];
        if let Some(text) = reasoning_text(delta) {
            let index = self.ensure(Open::Reasoning, out);
            out.push(Event::ReasoningDelta {
                index,
                text: text.into(),
            });
        }
        if let Some(text) = delta["content"].as_str().filter(|t| !t.is_empty()) {
            let index = self.ensure(Open::Text, out);
            out.push(Event::TextDelta {
                index,
                text: text.into(),
            });
        }
        for call in delta["tool_calls"].as_array().into_iter().flatten() {
            let chat_index = call["index"].as_u64().unwrap_or(0);
            let index = match self.tools.iter().find(|(i, _)| *i == chat_index) {
                Some((_, index)) => *index,
                None => {
                    self.close(out);
                    let index = self.next;
                    self.next += 1;
                    self.tools.push((chat_index, index));
                    self.open = Some((index, Open::Tool));
                    out.push(Event::PartStart {
                        index,
                        kind: PartKind::ToolCall {
                            id: call["id"]
                                .as_str()
                                .map(str::to_string)
                                .unwrap_or_else(|| new_id("call")),
                            name: call["function"]["name"].as_str().unwrap_or_default().into(),
                            kind: CallKindTag::Function,
                        },
                    });
                    index
                }
            };
            if let Some(args) = call["function"]["arguments"]
                .as_str()
                .filter(|a| !a.is_empty())
            {
                out.push(Event::ToolArgsDelta {
                    index,
                    delta: args.into(),
                });
            }
        }
        if let Some(f) = choice["finish_reason"].as_str() {
            self.finish = Some(stop_from(Some(f)));
        }
        false
    }

    fn end(&mut self, out: &mut Vec<Event>) {
        // Some compatible servers stop after `finish_reason` without `[DONE]`.
        if self.finish.is_some() {
            self.finish(out);
        } else {
            out.push(truncated());
        }
    }
}

/// A tool call whose input can't be streamed as JSON fragments (a custom or
/// local-shell call), held until it is complete.
struct Held {
    chat_index: usize,
    kind: CallKindTag,
    input: String,
}

/// IR events → Chat chunks.
pub(super) struct Encoder {
    ctx: ClientContext,
    id: String,
    model: String,
    started: bool,
    /// Part index → Chat tool-call index, for calls streamed as they come.
    tools: HashMap<usize, usize>,
    held: HashMap<usize, Held>,
    next_tool: usize,
    usage: Usage,
}

impl Encoder {
    pub(super) fn new(ctx: ClientContext) -> Self {
        Self {
            model: ctx.model.clone(),
            ctx,
            id: new_id("chatcmpl"),
            started: false,
            tools: HashMap::new(),
            held: HashMap::new(),
            next_tool: 0,
            usage: Usage::default(),
        }
    }

    fn chunk(&self, delta: Value, finish: Option<&str>) -> Bytes {
        sse::data(&json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": 0,
            "model": self.model,
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
        }))
    }

    fn start(&mut self, out: &mut Vec<Bytes>) {
        if !self.started {
            self.started = true;
            out.push(self.chunk(json!({"role": "assistant", "content": ""}), None));
        }
    }

    fn args(&self, chat_index: usize, arguments: &str) -> Bytes {
        self.chunk(
            json!({"tool_calls": [{"index": chat_index, "function": {"arguments": arguments}}]}),
            None,
        )
    }

    /// The final chunk carries the finish reason, then a usage-only chunk as
    /// `stream_options.include_usage` asks for, then the sentinel.
    fn finish(&mut self, stop: Stop, out: &mut Vec<Bytes>) {
        self.start(out);
        out.push(self.chunk(json!({}), Some(finish_reason(stop))));
        out.push(sse::data(&json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": 0,
            "model": self.model,
            "choices": [],
            "usage": usage_json(self.usage),
        })));
        out.push(sse::done());
    }
}

impl crate::wire::Encoder for Encoder {
    fn event(&mut self, event: Event, out: &mut Vec<Bytes>) -> bool {
        if let Event::Start { id, model } = &event {
            if !id.is_empty() {
                self.id = id.clone();
            }
            if self.ctx.model.is_empty() {
                self.model = model.clone();
            }
        }
        if !matches!(event, Event::Error { .. }) {
            self.start(out);
        }
        match event {
            Event::PartStart {
                index,
                kind: PartKind::ToolCall { id, name, kind },
            } => {
                let chat_index = self.next_tool;
                self.next_tool += 1;
                out.push(self.chunk(
                    json!({"tool_calls": [{
                        "index": chat_index,
                        "id": id,
                        "type": "function",
                        "function": {"name": name, "arguments": ""},
                    }]}),
                    None,
                ));
                if kind == CallKindTag::Function {
                    self.tools.insert(index, chat_index);
                } else {
                    self.held.insert(
                        index,
                        Held {
                            chat_index,
                            kind,
                            input: String::new(),
                        },
                    );
                }
            }
            Event::TextDelta { text, .. } => out.push(self.chunk(json!({"content": text}), None)),
            // Codex reads reasoning from this field; other clients ignore it.
            Event::ReasoningDelta { text, .. } => {
                out.push(self.chunk(json!({"reasoning_content": text}), None))
            }
            Event::ToolArgsDelta { index, delta } => {
                if let Some(chat_index) = self.tools.get(&index) {
                    out.push(self.args(*chat_index, &delta));
                } else if let Some(held) = self.held.get_mut(&index) {
                    held.input.push_str(&delta);
                }
            }
            Event::PartStop { index } => {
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
                    out.push(self.args(held.chat_index, &call_arguments(&kind)));
                }
            }
            Event::Usage(usage) => self.usage = usage,
            Event::Stop(stop) => {
                self.finish(stop, out);
                return true;
            }
            Event::Error { status, message } => {
                out.push(sse::data(
                    &json!({"error": {"type": error_type(status), "message": message}}),
                ));
                out.push(sse::done());
                return true;
            }
            Event::Start { .. } | Event::PartStart { .. } | Event::Carrier { .. } => {}
        }
        false
    }

    fn end(&mut self, out: &mut Vec<Bytes>) {
        self.finish(Stop::EndTurn, out);
    }
}
