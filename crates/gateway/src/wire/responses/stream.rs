//! Responses streams: output items added, filled and done, between
//! `response.created` and `response.completed`.

use std::collections::HashMap;

use bytes::Bytes;
use serde_json::{Value, json};

use super::{
    call_of, message_item, read_usage, reasoning_item, reasoning_text, response_object, stop_of,
    tool_item,
};
use crate::{
    ir::{self, CallKind, CallKindTag, Carrier, Event, PartKind, Stop, Usage},
    wire::{ClientContext, call_input, carrier_from_encrypted, new_id, sse},
};

/// What a streamed output item is, and whether its content has come in
/// deltas (otherwise it is taken from the finished item).
struct Item {
    kind: Option<PartKind>,
    filled: bool,
}

/// Responses events → IR events. Output indices become part indices.
#[derive(Default)]
pub(super) struct Decoder {
    started: bool,
    items: HashMap<usize, Item>,
    called: bool,
    usage: Usage,
}

fn part_kind(item: &Value) -> Option<PartKind> {
    Some(match item["type"].as_str()? {
        "message" => PartKind::Text,
        "reasoning" => PartKind::Reasoning,
        _ => {
            let call = call_of(item)?;
            let kind = match call.kind {
                CallKind::Function { .. } => CallKindTag::Function,
                CallKind::Custom { .. } => CallKindTag::Custom,
                CallKind::LocalShell { .. } => CallKindTag::LocalShell,
            };
            PartKind::ToolCall {
                id: call.id,
                name: call.name,
                kind,
            }
        }
    })
}

impl Decoder {
    fn start(&mut self, response: &Value, out: &mut Vec<Event>) {
        if !self.started {
            self.started = true;
            out.push(Event::Start {
                id: response["id"].as_str().unwrap_or_default().into(),
                model: response["model"].as_str().unwrap_or_default().into(),
            });
        }
    }

    fn added(&mut self, index: usize, item: &Value, out: &mut Vec<Event>) {
        let kind = part_kind(item);
        if let Some(kind) = &kind {
            out.push(Event::PartStart {
                index,
                kind: kind.clone(),
            });
        }
        self.items.insert(
            index,
            Item {
                kind,
                filled: false,
            },
        );
    }

    /// Takes what the finished `item` has that no delta brought, and closes
    /// its part.
    fn done(&mut self, index: usize, item: &Value, out: &mut Vec<Event>) {
        if !self.items.contains_key(&index) {
            self.added(index, item, out);
        }
        let Some(Item {
            kind: Some(kind),
            filled,
        }) = self.items.remove(&index)
        else {
            return;
        };
        match kind {
            PartKind::Text => {
                if !filled {
                    let text: String = item["content"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|c| c["text"].as_str())
                        .collect();
                    if !text.is_empty() {
                        out.push(Event::TextDelta { index, text });
                    }
                }
            }
            PartKind::Reasoning => {
                let text = reasoning_text(item);
                if !filled && !text.is_empty() {
                    out.push(Event::ReasoningDelta { index, text });
                }
                if let Some(carrier) = item["encrypted_content"].as_str().and_then(|c| {
                    carrier_from_encrypted(item["id"].as_str().unwrap_or_default(), c)
                }) {
                    out.push(Event::Carrier { index, carrier });
                }
            }
            PartKind::ToolCall { .. } => {
                self.called = true;
                if !filled && let Some(call) = call_of(item) {
                    let delta = match call.kind {
                        CallKind::Function { arguments } => arguments,
                        CallKind::Custom { input } => input,
                        kind => call_input(&kind).to_string(),
                    };
                    out.push(Event::ToolArgsDelta { index, delta });
                }
            }
        }
        out.push(Event::PartStop { index });
    }

    fn delta(&mut self, index: usize, out: &mut Vec<Event>, event: impl FnOnce() -> Event) {
        if let Some(item) = self.items.get_mut(&index)
            && item.kind.is_some()
        {
            item.filled = true;
            out.push(event());
        }
    }

    fn finish(&mut self, stop: Stop, out: &mut Vec<Event>) {
        let mut open: Vec<usize> = self
            .items
            .drain()
            .filter(|(_, item)| item.kind.is_some())
            .map(|(index, _)| index)
            .collect();
        open.sort_unstable();
        for index in open {
            out.push(Event::PartStop { index });
        }
        out.push(Event::Usage(self.usage));
        out.push(Event::Stop(stop));
    }
}

impl crate::wire::Decoder for Decoder {
    fn data(&mut self, data: &str, out: &mut Vec<Event>) -> bool {
        let Ok(event) = serde_json::from_str::<Value>(data) else {
            return false;
        };
        let index = event["output_index"].as_u64().unwrap_or(0) as usize;
        let delta = || event["delta"].as_str().unwrap_or_default().to_string();
        match event["type"].as_str().unwrap_or_default() {
            "response.created" | "response.in_progress" => self.start(&event["response"], out),
            "response.output_item.added" => {
                self.start(&Value::Null, out);
                self.added(index, &event["item"], out);
            }
            "response.output_text.delta" | "response.refusal.delta" => {
                self.delta(index, out, || Event::TextDelta {
                    index,
                    text: delta(),
                })
            }
            "response.reasoning_summary_part.added"
                if event["summary_index"].as_u64().unwrap_or(0) > 0 =>
            {
                self.delta(index, out, || Event::ReasoningDelta {
                    index,
                    text: "\n\n".into(),
                })
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => self
                .delta(index, out, || Event::ReasoningDelta {
                    index,
                    text: delta(),
                }),
            "response.function_call_arguments.delta" | "response.custom_tool_call_input.delta" => {
                self.delta(index, out, || Event::ToolArgsDelta {
                    index,
                    delta: delta(),
                })
            }
            "response.output_item.done" => {
                self.start(&Value::Null, out);
                self.done(index, &event["item"], out);
            }
            "response.completed" | "response.incomplete" => {
                let response = &event["response"];
                self.start(response, out);
                read_usage(&response["usage"], &mut self.usage);
                let stop = stop_of(response, self.called);
                self.finish(stop, out);
                return true;
            }
            "response.failed" | "error" => {
                let error = if event["type"] == "error" {
                    &event
                } else {
                    &event["response"]["error"]
                };
                out.push(Event::Error {
                    status: 500,
                    message: error["message"]
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| error.to_string()),
                });
                return true;
            }
            _ => {}
        }
        false
    }

    fn end(&mut self, out: &mut Vec<Event>) {
        let stop = if self.called {
            Stop::ToolUse
        } else {
            Stop::EndTurn
        };
        self.finish(stop, out);
    }
}

/// An output item being streamed to the client.
enum Open {
    Reasoning {
        output_index: usize,
        id: String,
        text: String,
        carrier: Option<Carrier>,
    },
    Text {
        output_index: usize,
        id: String,
        text: String,
    },
    /// Tool calls are sent whole, once complete: a custom tool's input is
    /// only known once its arguments are.
    Tool {
        output_index: usize,
        id: String,
        name: String,
        kind: CallKindTag,
        input: String,
    },
}

/// IR events → Responses events.
pub(super) struct Encoder {
    ctx: ClientContext,
    id: String,
    model: String,
    started: bool,
    seq: u64,
    next_output: usize,
    open: HashMap<usize, Open>,
    /// Finished items, by output index.
    done: Vec<(usize, Value)>,
    usage: Usage,
}

impl Encoder {
    pub(super) fn new(ctx: ClientContext) -> Self {
        Self {
            model: ctx.model.clone(),
            ctx,
            id: new_id("resp"),
            started: false,
            seq: 0,
            next_output: 0,
            open: HashMap::new(),
            done: Vec::new(),
            usage: Usage::default(),
        }
    }

    fn emit(&mut self, out: &mut Vec<Bytes>, kind: &str, mut data: Value) {
        data["type"] = json!(kind);
        data["sequence_number"] = json!(self.seq);
        self.seq += 1;
        out.push(sse::event(kind, &data));
    }

    fn start(&mut self, out: &mut Vec<Bytes>) {
        if self.started {
            return;
        }
        self.started = true;
        let response = response_object(&self.id, &self.model, "in_progress", Vec::new(), None);
        self.emit(out, "response.created", json!({"response": response}));
    }

    fn output_index(&mut self) -> usize {
        let index = self.next_output;
        self.next_output += 1;
        index
    }

    fn close(&mut self, open: Open, out: &mut Vec<Bytes>) {
        let (output_index, item) = match open {
            Open::Reasoning {
                output_index,
                id,
                text,
                carrier,
            } => {
                let mut item = reasoning_item(&text, carrier.as_ref());
                item["id"] = json!(id);
                self.emit(
                    out,
                    "response.reasoning_summary_text.done",
                    json!({
                        "item_id": id, "output_index": output_index, "summary_index": 0,
                        "text": text,
                    }),
                );
                (output_index, item)
            }
            Open::Text {
                output_index,
                id,
                text,
            } => {
                self.emit(
                    out,
                    "response.output_text.done",
                    json!({
                        "item_id": id, "output_index": output_index, "content_index": 0,
                        "text": text,
                    }),
                );
                self.emit(
                    out,
                    "response.content_part.done",
                    json!({
                        "item_id": id, "output_index": output_index, "content_index": 0,
                        "part": {"type": "output_text", "text": text, "annotations": []},
                    }),
                );
                (output_index, message_item(&id, &text))
            }
            Open::Tool {
                output_index,
                id,
                name,
                kind,
                input,
            } => {
                let kind = match kind {
                    CallKindTag::Function => CallKind::Function {
                        arguments: if input.trim().is_empty() {
                            "{}".into()
                        } else {
                            input
                        },
                    },
                    CallKindTag::Custom => CallKind::Custom { input },
                    CallKindTag::LocalShell => {
                        let v: Value = serde_json::from_str(&input).unwrap_or_else(|_| json!({}));
                        CallKind::LocalShell {
                            command: v["command"].clone(),
                            workdir: v["workdir"].clone(),
                            timeout_ms: v["timeout_ms"].clone(),
                        }
                    }
                };
                let item = tool_item(&ir::ToolCall { id, name, kind }, &self.ctx);
                self.emit(
                    out,
                    "response.output_item.added",
                    json!({"output_index": output_index, "item": item}),
                );
                (output_index, item)
            }
        };
        self.emit(
            out,
            "response.output_item.done",
            json!({"output_index": output_index, "item": item}),
        );
        self.done.push((output_index, item));
    }

    fn finish(&mut self, out: &mut Vec<Bytes>) {
        self.start(out);
        let mut open: Vec<(usize, Open)> = self.open.drain().collect();
        open.sort_by_key(|(index, _)| *index);
        for (_, item) in open {
            self.close(item, out);
        }
        self.done.sort_by_key(|(ix, _)| *ix);
        let output = self.done.iter().map(|(_, v)| v.clone()).collect();
        let response =
            response_object(&self.id, &self.model, "completed", output, Some(self.usage));
        self.emit(out, "response.completed", json!({"response": response}));
    }
}

impl crate::wire::Encoder for Encoder {
    fn event(&mut self, event: Event, out: &mut Vec<Bytes>) -> bool {
        if let Event::Start { model, .. } = &event
            && self.ctx.model.is_empty()
        {
            self.model = model.clone();
        }
        self.start(out);
        match event {
            Event::Start { .. } => {}
            Event::PartStart { index, kind } => {
                let output_index = self.output_index();
                let open = match kind {
                    PartKind::Reasoning => {
                        let id = new_id("rs");
                        self.emit(
                            out,
                            "response.output_item.added",
                            json!({
                                "output_index": output_index,
                                "item": {"type": "reasoning", "id": id, "summary": []},
                            }),
                        );
                        self.emit(
                            out,
                            "response.reasoning_summary_part.added",
                            json!({
                                "item_id": id, "output_index": output_index, "summary_index": 0,
                                "part": {"type": "summary_text", "text": ""},
                            }),
                        );
                        Open::Reasoning {
                            output_index,
                            id,
                            text: String::new(),
                            carrier: None,
                        }
                    }
                    PartKind::Text => {
                        let id = new_id("msg");
                        self.emit(
                            out,
                            "response.output_item.added",
                            json!({
                                "output_index": output_index,
                                "item": {"type": "message", "id": id, "role": "assistant",
                                         "status": "in_progress", "content": []},
                            }),
                        );
                        self.emit(
                            out,
                            "response.content_part.added",
                            json!({
                                "item_id": id, "output_index": output_index, "content_index": 0,
                                "part": {"type": "output_text", "text": "", "annotations": []},
                            }),
                        );
                        Open::Text {
                            output_index,
                            id,
                            text: String::new(),
                        }
                    }
                    PartKind::ToolCall { id, name, kind } => Open::Tool {
                        output_index,
                        id,
                        name,
                        kind,
                        input: String::new(),
                    },
                };
                self.open.insert(index, open);
            }
            Event::ReasoningDelta { index, text: delta } => {
                if let Some(Open::Reasoning {
                    output_index,
                    id,
                    text,
                    ..
                }) = self.open.get_mut(&index)
                {
                    text.push_str(&delta);
                    let data = json!({
                        "item_id": id, "output_index": output_index, "summary_index": 0,
                        "delta": delta,
                    });
                    self.emit(out, "response.reasoning_summary_text.delta", data);
                }
            }
            Event::TextDelta { index, text: delta } => {
                if let Some(Open::Text {
                    output_index,
                    id,
                    text,
                }) = self.open.get_mut(&index)
                {
                    text.push_str(&delta);
                    let data = json!({
                        "item_id": id, "output_index": output_index, "content_index": 0,
                        "delta": delta,
                    });
                    self.emit(out, "response.output_text.delta", data);
                }
            }
            Event::Carrier { index, carrier } => {
                if let Some(Open::Reasoning { carrier: c, .. }) = self.open.get_mut(&index) {
                    *c = Some(carrier);
                }
            }
            Event::ToolArgsDelta { index, delta } => {
                if let Some(Open::Tool { input, .. }) = self.open.get_mut(&index) {
                    input.push_str(&delta);
                }
            }
            Event::PartStop { index } => {
                if let Some(open) = self.open.remove(&index) {
                    self.close(open, out);
                }
            }
            Event::Usage(usage) => self.usage = usage,
            Event::Stop(_) => {
                self.finish(out);
                return true;
            }
            Event::Error { message, .. } => {
                let mut response =
                    response_object(&self.id, &self.model, "failed", Vec::new(), None);
                response["error"] = json!({"code": "server_error", "message": message});
                self.emit(out, "response.failed", json!({"response": response}));
                return true;
            }
        }
        false
    }

    fn end(&mut self, out: &mut Vec<Bytes>) {
        self.finish(out);
    }
}
