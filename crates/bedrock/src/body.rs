//! Shaping an Anthropic Messages request for Bedrock's `InvokeModel`.
//!
//! Bedrock takes the Anthropic body almost verbatim, with three differences:
//! the model is in the URL rather than the body, streaming is chosen by the
//! operation, and the body must name the Bedrock-flavoured
//! [`ANTHROPIC_VERSION`]. Anything else it doesn't know is a
//! `ValidationException`, so fields go through an allowlist rather than the
//! gateway's learn-from-the-error repair loop.

use serde_json::{Value, json};

/// The `anthropic_version` Bedrock expects in the body.
pub const ANTHROPIC_VERSION: &str = "bedrock-2023-05-31";

/// The fields Bedrock accepts in an Anthropic Messages body.
const ALLOWED: &[&str] = &[
    "messages",
    "system",
    "max_tokens",
    "temperature",
    "top_p",
    "top_k",
    "stop_sequences",
    "tools",
    "tool_choice",
    "thinking",
    // Effort and structured output, which Bedrock takes on the models that
    // support them.
    "output_config",
];

/// `req` (an Anthropic Messages request as a client sent it) as a Bedrock
/// `InvokeModel` body.
///
/// `anthropic-beta` headers are deliberately not forwarded: Claude Code asks
/// for first-party betas that Bedrock rejects outright, and dropping them
/// only loses the opt-in behaviour, where passing them loses the request.
pub fn bedrock_body(req: &Value) -> Value {
    let mut body = json!({ "anthropic_version": ANTHROPIC_VERSION });
    let (Some(out), Some(fields)) = (body.as_object_mut(), req.as_object()) else {
        return body;
    };
    for key in ALLOWED {
        if let Some(value) = fields.get(*key) {
            out.insert((*key).to_string(), value.clone());
        }
    }
    if tracing::enabled!(tracing::Level::DEBUG) {
        let dropped: Vec<&str> = fields
            .keys()
            .map(String::as_str)
            .filter(|k| !ALLOWED.contains(k) && !matches!(*k, "model" | "stream"))
            .collect();
        if !dropped.is_empty() {
            tracing::debug!("Bedrock doesn't take these fields; dropped {dropped:?}");
        }
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_what_bedrock_takes_and_drops_the_rest() {
        let body = bedrock_body(&json!({
            "model": "us.anthropic.claude-opus-5-5",
            "stream": true,
            "max_tokens": 4096,
            "system": "be brief",
            "messages": [{"role": "user", "content": "hi"}],
            "thinking": {"type": "enabled", "budget_tokens": 1024},
            "tools": [{"name": "Read", "input_schema": {"type": "object"}}],
            "metadata": {"user_id": "someone"},
            "effort": "high",
            "output_config": {"effort": "high"},
        }));
        assert_eq!(body["anthropic_version"], ANTHROPIC_VERSION);
        assert_eq!(body["max_tokens"], 4096);
        assert_eq!(body["system"], "be brief");
        assert_eq!(body["thinking"]["budget_tokens"], 1024);
        assert!(body["tools"].is_array());
        assert_eq!(body["output_config"]["effort"], "high");
        for gone in ["model", "stream", "metadata", "effort"] {
            assert!(body.get(gone).is_none(), "{gone} should be dropped");
        }
    }

    #[test]
    fn survives_a_body_that_is_not_an_object() {
        assert_eq!(
            bedrock_body(&json!("nonsense"))["anthropic_version"],
            ANTHROPIC_VERSION
        );
    }
}
