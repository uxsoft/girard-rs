use super::*;

struct ToolAcc {
    chat_index: u64,
    output_index: usize,
    call_id: String,
    name: String,
    arguments: String,
}

struct OpenItem {
    output_index: usize,
    id: String,
    text: String,
}

struct StreamState {
    id: String,
    model: String,
    ctx: ChatContext,
    seq: u64,
    next_output: usize,
    reasoning: Option<OpenItem>,
    text: Option<OpenItem>,
    tools: Vec<ToolAcc>,
    /// Finished items, by output index.
    done: Vec<(usize, Value)>,
    usage: TokenUsage,
}

impl StreamState {
    fn emit(&mut self, out: &mut Vec<Bytes>, kind: &str, mut data: Value) {
        data["type"] = json!(kind);
        data["sequence_number"] = json!(self.seq);
        self.seq += 1;
        out.push(Bytes::from(format!("event: {kind}\ndata: {data}\n\n")));
    }

    fn start(&mut self, out: &mut Vec<Bytes>) {
        let response = response_object(&self.id, &self.model, "in_progress", Vec::new(), None);
        self.emit(out, "response.created", json!({"response": response}));
    }

    fn close_reasoning(&mut self, out: &mut Vec<Bytes>) {
        let Some(r) = self.reasoning.take() else {
            return;
        };
        let item = reasoning_item(&r.id, &r.text);
        self.emit(
            out,
            "response.reasoning_summary_text.done",
            json!({
                "item_id": r.id, "output_index": r.output_index, "summary_index": 0, "text": r.text,
            }),
        );
        self.emit(
            out,
            "response.output_item.done",
            json!({"output_index": r.output_index, "item": item}),
        );
        self.done.push((r.output_index, item));
    }

    fn close_text(&mut self, out: &mut Vec<Bytes>) {
        let Some(t) = self.text.take() else { return };
        let item = message_item(&t.id, &t.text);
        self.emit(
            out,
            "response.output_text.done",
            json!({
                "item_id": t.id, "output_index": t.output_index, "content_index": 0, "text": t.text,
            }),
        );
        self.emit(
            out,
            "response.content_part.done",
            json!({
                "item_id": t.id, "output_index": t.output_index, "content_index": 0,
                "part": {"type": "output_text", "text": t.text, "annotations": []},
            }),
        );
        self.emit(
            out,
            "response.output_item.done",
            json!({"output_index": t.output_index, "item": item}),
        );
        self.done.push((t.output_index, item));
    }

    fn handle_chunk(&mut self, chunk: &Value, out: &mut Vec<Bytes>) -> Result<(), String> {
        if let Some(err) = chunk.get("error").filter(|e| !e.is_null()) {
            return Err(err["message"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| err.to_string()));
        }
        self.usage.read(&chunk["usage"]);
        let Some(choice) = chunk["choices"].get(0) else {
            return Ok(());
        };
        let delta = &choice["delta"];
        if let Some(r) = reasoning_delta(delta) {
            if self.reasoning.is_none() {
                let item = OpenItem {
                    output_index: self.next_output,
                    id: new_id("rs"),
                    text: String::new(),
                };
                self.next_output += 1;
                self.emit(
                    out,
                    "response.output_item.added",
                    json!({
                        "output_index": item.output_index,
                        "item": {"type": "reasoning", "id": item.id, "summary": []},
                    }),
                );
                self.emit(
                    out,
                    "response.reasoning_summary_part.added",
                    json!({
                        "item_id": item.id, "output_index": item.output_index, "summary_index": 0,
                        "part": {"type": "summary_text", "text": ""},
                    }),
                );
                self.reasoning = Some(item);
            }
            let r_item = self.reasoning.as_mut().unwrap();
            r_item.text.push_str(r);
            let (id, ix) = (r_item.id.clone(), r_item.output_index);
            self.emit(
                out,
                "response.reasoning_summary_text.delta",
                json!({
                    "item_id": id, "output_index": ix, "summary_index": 0, "delta": r,
                }),
            );
        }
        if let Some(text) = delta["content"].as_str()
            && !text.is_empty()
        {
            self.close_reasoning(out);
            if self.text.is_none() {
                let item = OpenItem {
                    output_index: self.next_output,
                    id: new_id("msg"),
                    text: String::new(),
                };
                self.next_output += 1;
                self.emit(out, "response.output_item.added", json!({
                    "output_index": item.output_index,
                    "item": {"type": "message", "id": item.id, "role": "assistant", "status": "in_progress", "content": []},
                }));
                self.emit(
                    out,
                    "response.content_part.added",
                    json!({
                        "item_id": item.id, "output_index": item.output_index, "content_index": 0,
                        "part": {"type": "output_text", "text": "", "annotations": []},
                    }),
                );
                self.text = Some(item);
            }
            let t = self.text.as_mut().unwrap();
            t.text.push_str(text);
            let (id, ix) = (t.id.clone(), t.output_index);
            self.emit(
                out,
                "response.output_text.delta",
                json!({
                    "item_id": id, "output_index": ix, "content_index": 0, "delta": text,
                }),
            );
        }
        for call in delta["tool_calls"].as_array().into_iter().flatten() {
            self.close_reasoning(out);
            let chat_index = call["index"].as_u64().unwrap_or(0);
            let pos = match self.tools.iter().position(|t| t.chat_index == chat_index) {
                Some(p) => p,
                None => {
                    let acc = ToolAcc {
                        chat_index,
                        output_index: self.next_output,
                        call_id: call["id"]
                            .as_str()
                            .map(str::to_string)
                            .unwrap_or_else(|| new_id("call")),
                        name: call["function"]["name"]
                            .as_str()
                            .unwrap_or_default()
                            .to_string(),
                        arguments: String::new(),
                    };
                    self.next_output += 1;
                    self.tools.push(acc);
                    self.tools.len() - 1
                }
            };
            let acc = &mut self.tools[pos];
            if acc.name.is_empty()
                && let Some(n) = call["function"]["name"].as_str()
            {
                acc.name = n.to_string();
            }
            if let Some(args) = call["function"]["arguments"].as_str() {
                acc.arguments.push_str(args);
            }
        }
        Ok(())
    }

    fn finish(&mut self, out: &mut Vec<Bytes>) {
        self.close_reasoning(out);
        self.close_text(out);
        for t in std::mem::take(&mut self.tools) {
            let args = if t.arguments.trim().is_empty() {
                "{}"
            } else {
                &t.arguments
            };
            let item = tool_item(&t.call_id, &t.name, args, &self.ctx);
            self.emit(
                out,
                "response.output_item.added",
                json!({"output_index": t.output_index, "item": item}),
            );
            self.emit(
                out,
                "response.output_item.done",
                json!({"output_index": t.output_index, "item": item}),
            );
            self.done.push((t.output_index, item));
        }
        self.done.sort_by_key(|(ix, _)| *ix);
        let output = self.done.iter().map(|(_, v)| v.clone()).collect();
        let response =
            response_object(&self.id, &self.model, "completed", output, Some(self.usage));
        self.emit(out, "response.completed", json!({"response": response}));
    }

    fn fail(&mut self, message: &str, out: &mut Vec<Bytes>) {
        let mut response = response_object(&self.id, &self.model, "failed", Vec::new(), None);
        response["error"] = json!({"code": "server_error", "message": message});
        self.emit(out, "response.failed", json!({"response": response}));
    }
}

/// Converts a Chat Completions SSE byte stream into Responses SSE events.
pub fn stream_chat_to_responses<S, E>(
    input: S,
    model: String,
    ctx: ChatContext,
) -> impl Stream<Item = Bytes>
where
    S: Stream<Item = Result<Bytes, E>> + Send + 'static,
    E: std::fmt::Display,
{
    async_stream::stream! {
        let mut state = StreamState {
            id: new_id("resp"), model, ctx, seq: 0, next_output: 0,
            reasoning: None, text: None, tools: Vec::new(), done: Vec::new(),
            usage: TokenUsage::default(),
        };
        let mut out = Vec::new();
        state.start(&mut out);
        for b in out.drain(..) { yield b; }
        let mut lines = agent_core::sse::Lines::default();
        futures::pin_mut!(input);
        while let Some(chunk) = input.next().await {
            let chunk = match chunk {
                Ok(c) => c,
                Err(e) => {
                    state.fail(&e.to_string(), &mut out);
                    for b in out.drain(..) { yield b; }
                    return;
                }
            };
            for line in lines.push(&chunk) {
                let Some(data) = line.strip_prefix("data:").map(str::trim) else { continue };
                if data == "[DONE]" {
                    state.finish(&mut out);
                    for b in out.drain(..) { yield b; }
                    return;
                }
                if let Ok(v) = serde_json::from_str::<Value>(data)
                    && let Err(message) = state.handle_chunk(&v, &mut out)
                {
                    state.fail(&message, &mut out);
                    for b in out.drain(..) { yield b; }
                    return;
                }
                for b in out.drain(..) { yield b; }
            }
        }
        state.finish(&mut out);
        for b in out.drain(..) { yield b; }
    }
}
