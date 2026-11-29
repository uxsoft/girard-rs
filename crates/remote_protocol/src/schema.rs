//! The JSON schema of every message, for clients in other languages.

use schemars::JsonSchema;

use crate::{push, relay, rpc};

/// Every top-level message, so one schema document defines them all.
#[allow(dead_code)]
#[derive(JsonSchema)]
#[schemars(title = "Girard remote protocol")]
struct Protocol {
    controller: rpc::ControllerMessage,
    host: rpc::HostMessage,
    relay_client: relay::ClientMessage,
    relay: relay::RelayMessage,
    push: push::PushBody,
    push_forward: push::ForwardPush,
    push_forward_result: push::ForwardResult,
}

/// The schema as committed in `schema/remote-protocol.schema.json`.
pub fn generate() -> String {
    crate::canonical_json(serde_json::to_value(schemars::schema_for!(Protocol)).unwrap())
}
