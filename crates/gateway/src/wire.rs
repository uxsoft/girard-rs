//! One codec per wire format, each translating between its format and the
//! [`ir`](crate::ir): requests, complete responses and streams, both ways.
//!
//! The gateway passes a request through untouched when the upstream serves
//! the client's format, and otherwise decodes it with the client's codec and
//! encodes it with the upstream's, then does the reverse for the answer. A
//! new wire format therefore costs one codec, and a new harness only has to
//! name the format it speaks.

mod chat;
mod messages;
mod responses;
mod sse;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, HashSet};

use agent_core::WireApi;
use anyhow::Result;
use bytes::Bytes;
use futures::{StreamExt, stream::BoxStream};
use serde_json::{Value, json};

use crate::{
    UpstreamError,
    ir::{self, CallKind, CallKindTag, Carrier, Event, Part, PartKind},
};

/// An upstream's streamed body; a transport failure ends it with `Err`.
pub type ByteStream = BoxStream<'static, Result<Bytes, String>>;
pub type EventStream = BoxStream<'static, Event>;

/// What encoding the answer for a client needs to remember of its request.
#[derive(Clone, Debug, Default)]
pub struct ClientContext {
    /// The model the client asked for, as the answer should name it.
    pub model: String,
    /// Freeform (`type: "custom"`) tools the client offered: upstreams that
    /// lack them get a function taking one `input` string instead, and its
    /// calls go back to the client as custom tool calls.
    pub custom_tools: HashSet<String>,
    /// The client offered the built-in `local_shell` tool.
    pub local_shell: bool,
    /// Functions the client offered inside a Responses `namespace` tool
    /// (Codex's MCP servers and multi-agent tools), by the flat name they go
    /// upstream as: their namespace and their own name, which their calls
    /// go back to the client with.
    pub namespaced: HashMap<String, (String, String)>,
}

impl ClientContext {
    /// The flat name the namespaced function `namespace`.`name` went
    /// upstream as, for a call or a `tool_choice` naming it. A function the
    /// request no longer offers gets the name it would have had.
    fn flat_name(&self, namespace: &str, name: &str) -> String {
        self.namespaced
            .iter()
            .find(|(_, (ns, n))| ns == namespace && n == name)
            .map(|(flat, _)| flat.clone())
            .unwrap_or_else(|| {
                namespaced_name(namespace, name, &HashSet::new()).unwrap_or_default()
            })
    }
}

/// The longest tool name OpenAI's and Anthropic's APIs accept.
const MAX_TOOL_NAME: usize = 64;

/// The flat name a function in a Responses `namespace` tool goes by on
/// wires without namespaces: `<namespace>__<name>`, with every character
/// those APIs don't allow in a name (`^[a-zA-Z0-9_-]{1,64}$`) made `_`. A
/// name that is too long, or already `taken` by another tool, is cut and
/// ends in a hash of the namespace and the name. `None` if even that is
/// taken.
fn namespaced_name(namespace: &str, name: &str, taken: &HashSet<String>) -> Option<String> {
    let flat: String = format!("{namespace}__{name}")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if flat.len() <= MAX_TOOL_NAME && !taken.contains(&flat) {
        return Some(flat);
    }
    // FNV-1a, stable across processes unlike `DefaultHasher`, of the two
    // parts apart: `a__b`.`c` and `a`.`b__c` hash differently.
    let hash = namespace
        .bytes()
        .chain([0])
        .chain(name.bytes())
        .fold(0x811c_9dc5_u32, |h, b| {
            (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
        });
    let suffix = format!("_{hash:08x}");
    // `flat` is ASCII, so any cut is a character boundary.
    let cut = flat.len().min(MAX_TOOL_NAME - suffix.len());
    let hashed = format!("{}{suffix}", &flat[..cut]);
    (!taken.contains(&hashed)).then_some(hashed)
}

pub trait Codec: Send + Sync {
    /// The endpoint path, relative to an upstream's API base.
    fn path(&self) -> &'static str;
    fn decode_request(&self, req: &Value) -> Result<(ir::Request, ClientContext)>;
    fn encode_request(&self, req: &ir::Request) -> Value;
    fn decode_response(&self, resp: &Value) -> Result<ir::Response>;
    fn encode_response(&self, resp: &ir::Response, ctx: &ClientContext) -> Value;
    fn decode_stream(&self, input: ByteStream) -> EventStream;
    fn encode_stream(&self, events: EventStream, ctx: ClientContext) -> BoxStream<'static, Bytes>;
}

pub fn codec(wire: WireApi) -> &'static dyn Codec {
    match wire {
        WireApi::Messages => &messages::Messages,
        WireApi::Responses => &responses::Responses,
        WireApi::ChatCompletions => &chat::Chat,
    }
}

/// A complete answer as the events streaming it would have produced.
pub fn events_of(resp: ir::Response) -> EventStream {
    let mut events = vec![Event::Start {
        id: resp.id,
        model: resp.model,
    }];
    for (index, part) in resp.parts.into_iter().enumerate() {
        let (kind, mut body) = match part {
            Part::Text { text, .. } => (PartKind::Text, vec![Event::TextDelta { index, text }]),
            Part::Reasoning { text, carrier } => {
                let mut body = vec![Event::ReasoningDelta { index, text }];
                body.extend(carrier.map(|carrier| Event::Carrier { index, carrier }));
                (PartKind::Reasoning, body)
            }
            Part::ToolCall(call) => {
                let (tag, delta) = match call.kind {
                    CallKind::Function { arguments } => (CallKindTag::Function, arguments),
                    CallKind::Custom { input } => (CallKindTag::Custom, input),
                    kind => (CallKindTag::LocalShell, call_input(&kind).to_string()),
                };
                let kind = PartKind::ToolCall {
                    id: call.id,
                    name: call.name,
                    kind: tag,
                };
                (kind, vec![Event::ToolArgsDelta { index, delta }])
            }
            Part::Image(_) | Part::ToolResult { .. } => continue,
        };
        events.push(Event::PartStart { index, kind });
        events.append(&mut body);
        events.push(Event::PartStop { index });
    }
    events.push(Event::Usage(resp.usage));
    events.push(Event::Stop(resp.stop));
    futures::stream::iter(events).boxed()
}

/// A part being gathered from a stream.
enum Gathered {
    Text(String),
    Reasoning(String, Option<Carrier>),
    Call(String, String, CallKindTag, String),
}

/// Gathers a stream into the complete answer; a streamed error becomes an
/// [`UpstreamError`] with its status.
pub async fn collect(mut events: EventStream) -> Result<ir::Response> {
    let mut resp = ir::Response::default();
    let mut parts = BTreeMap::new();
    while let Some(event) = events.next().await {
        match event {
            Event::Start { id, model } => (resp.id, resp.model) = (id, model),
            Event::PartStart { index, kind } => {
                let part = match kind {
                    PartKind::Text => Gathered::Text(String::new()),
                    PartKind::Reasoning => Gathered::Reasoning(String::new(), None),
                    PartKind::ToolCall { id, name, kind } => {
                        Gathered::Call(id, name, kind, String::new())
                    }
                };
                parts.insert(index, part);
            }
            Event::TextDelta { index, text: delta }
            | Event::ReasoningDelta { index, text: delta }
            | Event::ToolArgsDelta { index, delta } => match parts.get_mut(&index) {
                Some(
                    Gathered::Text(text)
                    | Gathered::Reasoning(text, _)
                    | Gathered::Call(_, _, _, text),
                ) => text.push_str(&delta),
                None => {}
            },
            Event::Carrier { index, carrier } => {
                if let Some(Gathered::Reasoning(_, c)) = parts.get_mut(&index) {
                    *c = Some(carrier);
                }
            }
            Event::PartStop { .. } => {}
            Event::Usage(usage) => resp.usage = usage,
            Event::Stop(stop) => {
                resp.stop = stop;
                break;
            }
            Event::Error { status, message } => {
                return Err(anyhow::Error::new(UpstreamError { status, message }));
            }
        }
    }
    resp.parts = parts
        .into_values()
        .map(|part| match part {
            Gathered::Text(text) => Part::text(text),
            Gathered::Reasoning(text, carrier) => Part::Reasoning { text, carrier },
            Gathered::Call(id, name, tag, input) => {
                let kind = match tag {
                    CallKindTag::Function => CallKind::Function { arguments: input },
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
                Part::ToolCall(ir::ToolCall { id, name, kind })
            }
        })
        .collect();
    Ok(resp)
}

/// The name a `local_shell` call goes by on wires without the built-in tool.
const LOCAL_SHELL: &str = "local_shell";

fn new_id(prefix: &str) -> String {
    format!("{prefix}_{}", uuid::Uuid::new_v4().simple())
}

/// The texts among `parts`, joined with `sep`.
fn joined_text(parts: &[ir::Part], sep: &str) -> String {
    parts
        .iter()
        .filter_map(ir::Part::as_text)
        .collect::<Vec<_>>()
        .join(sep)
}

/// A call's input as a JSON object: what Anthropic's `tool_use.input` holds,
/// and what a Chat function call's `arguments` encode.
fn call_input(kind: &CallKind) -> Value {
    match kind {
        CallKind::Function { arguments } => {
            serde_json::from_str::<Value>(arguments).unwrap_or_else(|_| json!({}))
        }
        CallKind::Custom { input } => json!({"input": input}),
        CallKind::LocalShell {
            command,
            workdir,
            timeout_ms,
        } => json!({"command": command, "workdir": workdir, "timeout_ms": timeout_ms}),
    }
}

/// A call's input as a Chat function call's `arguments` string.
fn call_arguments(kind: &CallKind) -> String {
    match kind {
        CallKind::Function { arguments } => arguments.clone(),
        other => call_input(other).to_string(),
    }
}

/// What a function call an upstream made stands for on the client's side:
/// the custom or local-shell tool it was offered as.
fn client_call(name: &str, kind: CallKind, ctx: &ClientContext) -> CallKind {
    let CallKind::Function { arguments } = kind else {
        return kind;
    };
    let args = || serde_json::from_str::<Value>(&arguments).unwrap_or_else(|_| json!({}));
    if ctx.custom_tools.contains(name) {
        let input = args()["input"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| arguments.clone());
        return CallKind::Custom { input };
    }
    if ctx.local_shell && name == LOCAL_SHELL {
        let args = args();
        return CallKind::LocalShell {
            command: args["command"].clone(),
            workdir: args["workdir"].clone(),
            timeout_ms: args["timeout_ms"].clone(),
        };
    }
    CallKind::Function { arguments }
}

/// The function schema a custom tool is offered as where custom tools don't
/// exist, and the description that tells the model its grammar.
fn custom_as_function(description: &str, format: Option<&Value>) -> (String, Value) {
    let mut description = description.to_string();
    if let Some(format) = format
        && let Some(definition) = format["definition"].as_str()
    {
        description.push_str(&format!(
            "\n\nThe `input` argument is raw text following this {} grammar:\n{definition}",
            format["syntax"].as_str().unwrap_or("")
        ));
    }
    let schema = json!({
        "type": "object",
        "properties": {"input": {"type": "string", "description": "The raw tool input."}},
        "required": ["input"],
    });
    (description, schema)
}

fn local_shell_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "command": {"type": "array", "items": {"type": "string"}},
            "workdir": {"type": "string"},
            "timeout_ms": {"type": "number"},
        },
        "required": ["command"],
    })
}

const LOCAL_SHELL_DESCRIPTION: &str = "Runs a shell command and returns its output.";

/// The function a tool becomes on a wire that has only functions; `None`
/// for tools the upstream would have to run itself.
fn tool_as_function(tool: &ir::Tool) -> Option<(String, String, Value)> {
    match &tool.kind {
        ir::ToolKind::Function => Some((
            tool.name.clone(),
            tool.description.clone(),
            if tool.schema.is_object() {
                tool.schema.clone()
            } else {
                json!({"type": "object", "properties": {}})
            },
        )),
        ir::ToolKind::Custom { format } => {
            let (description, schema) = custom_as_function(&tool.description, format.as_ref());
            Some((tool.name.clone(), description, schema))
        }
        ir::ToolKind::LocalShell => Some((
            LOCAL_SHELL.to_string(),
            LOCAL_SHELL_DESCRIPTION.to_string(),
            local_shell_schema(),
        )),
        ir::ToolKind::WebSearch => None,
    }
}

// Reasoning state crosses vendors inside the other vendor's opaque field,
// marked so it can be told apart on its way back.
const ANTHROPIC_MARK: &str = "girard:anthropic:";
const ANTHROPIC_REDACTED_MARK: &str = "girard:anthropic-redacted:";
const OPENAI_MARK: &str = "girard:openai:";

/// A thinking block's `signature` for `carrier`.
fn carrier_to_signature(carrier: &Carrier) -> String {
    match carrier {
        Carrier::AnthropicSignature(sig) | Carrier::AnthropicRedacted(sig) => sig.clone(),
        Carrier::OpenAiEncrypted { id, content } => format!("{OPENAI_MARK}{id}:{content}"),
    }
}

/// The carrier in a thinking block's `signature`.
fn carrier_from_signature(signature: &str) -> Option<Carrier> {
    if signature.is_empty() {
        return None;
    }
    if let Some((id, content)) = signature
        .strip_prefix(OPENAI_MARK)
        .and_then(|rest| rest.split_once(':'))
    {
        return Some(Carrier::OpenAiEncrypted {
            id: id.to_string(),
            content: content.to_string(),
        });
    }
    Some(Carrier::AnthropicSignature(signature.to_string()))
}

/// A Responses reasoning item's `encrypted_content` for `carrier`.
fn carrier_to_encrypted(carrier: &Carrier) -> String {
    match carrier {
        Carrier::AnthropicSignature(sig) => format!("{ANTHROPIC_MARK}{sig}"),
        Carrier::AnthropicRedacted(data) => format!("{ANTHROPIC_REDACTED_MARK}{data}"),
        Carrier::OpenAiEncrypted { content, .. } => content.clone(),
    }
}

/// The carrier in a Responses reasoning item `id`'s `encrypted_content`.
fn carrier_from_encrypted(id: &str, content: &str) -> Option<Carrier> {
    if content.is_empty() {
        return None;
    }
    if let Some(data) = content.strip_prefix(ANTHROPIC_REDACTED_MARK) {
        return Some(Carrier::AnthropicRedacted(data.to_string()));
    }
    if let Some(sig) = content.strip_prefix(ANTHROPIC_MARK) {
        return Some(Carrier::AnthropicSignature(sig.to_string()));
    }
    Some(Carrier::OpenAiEncrypted {
        id: id.to_string(),
        content: content.to_string(),
    })
}

/// Turns the `data:` payloads of an SSE body into IR events.
trait Decoder: Send + 'static {
    /// Handles one payload; true once the stream is complete.
    fn data(&mut self, data: &str, out: &mut Vec<Event>) -> bool;
    /// The body ended without saying it was complete: the connection
    /// dropped, unless the wire lets a finished answer omit its end marker.
    fn end(&mut self, out: &mut Vec<Event>);
}

/// What a decoder reports for a body that ended before the answer did, so
/// a dropped connection doesn't pass for a finished answer.
fn truncated() -> Event {
    Event::Error {
        status: 502,
        message: "upstream stream ended before the response was complete".into(),
    }
}

fn decode_with(mut input: ByteStream, mut decoder: impl Decoder) -> EventStream {
    async_stream::stream! {
        let mut events = agent_core::sse::Events::default();
        let mut out = Vec::new();
        while let Some(chunk) = input.next().await {
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(message) => {
                    yield Event::Error { status: 502, message };
                    return;
                }
            };
            for data in events.push(&chunk) {
                let complete = decoder.data(data.trim(), &mut out);
                for e in out.drain(..) { yield e; }
                if complete { return; }
            }
        }
        if let Some(data) = events.finish() {
            let complete = decoder.data(data.trim(), &mut out);
            for e in out.drain(..) { yield e; }
            if complete { return; }
        }
        decoder.end(&mut out);
        for e in out.drain(..) { yield e; }
    }
    .boxed()
}

/// Turns IR events into a wire's SSE body.
trait Encoder: Send + 'static {
    /// Handles one event; true once the stream is complete.
    fn event(&mut self, event: Event, out: &mut Vec<Bytes>) -> bool;
    /// The events ended without a `Stop` or `Error`.
    fn end(&mut self, out: &mut Vec<Bytes>);
}

fn encode_with(mut events: EventStream, mut encoder: impl Encoder) -> BoxStream<'static, Bytes> {
    async_stream::stream! {
        let mut out = Vec::new();
        while let Some(event) = events.next().await {
            let complete = encoder.event(event, &mut out);
            for b in out.drain(..) { yield b; }
            if complete { return; }
        }
        encoder.end(&mut out);
        for b in out.drain(..) { yield b; }
    }
    .boxed()
}
