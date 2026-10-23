//! Server-sent event framing.

use bytes::Bytes;
use serde_json::Value;

/// A named event, as Anthropic and the Responses API frame them.
pub(super) fn event(kind: &str, data: &Value) -> Bytes {
    Bytes::from(format!("event: {kind}\ndata: {data}\n\n"))
}

/// An unnamed event, as Chat Completions frames them.
pub(super) fn data(data: &Value) -> Bytes {
    Bytes::from(format!("data: {data}\n\n"))
}

/// The sentinel that ends a Chat Completions stream.
pub(super) fn done() -> Bytes {
    Bytes::from_static(b"data: [DONE]\n\n")
}
