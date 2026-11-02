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
    // Auto mode's server-side review of tool calls, with its beta (see
    // `SAFEGUARD_BETA_PREFIX`).
    "safeguards",
];

/// The `anthropic-beta` values that pair with `safeguards`. A prefix, so a
/// Claude Code release that moves the date keeps working.
const SAFEGUARD_BETA_PREFIX: &str = "dangerous-tool-use-";

/// Those of a client's `anthropic-beta` values that pair with `safeguards`.
pub fn safeguard_betas<'a>(client_betas: impl Iterator<Item = &'a str>) -> Vec<String> {
    client_betas
        .filter(|beta| beta.starts_with(SAFEGUARD_BETA_PREFIX))
        .map(str::to_string)
        .collect()
}

/// Whether Bedrock's `message` refuses `safeguards` or their beta, the only
/// beta [`bedrock_body`] sends ("invalid beta flag" names neither).
pub fn refuses_safeguards(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    ["safeguards", SAFEGUARD_BETA_PREFIX, "invalid beta flag"]
        .iter()
        .any(|word| message.contains(word))
}

/// `req` (an Anthropic Messages request as a client sent it) as a Bedrock
/// `InvokeModel` body.
///
/// Betas are deliberately not forwarded, with one exception: Claude Code asks
/// for first-party betas that Bedrock rejects outright, and dropping them
/// only loses the opt-in behaviour, where passing them loses the request.
/// The exception is [`safeguard_betas`], which go in the body's
/// `anthropic_beta`; `safeguards` and their beta travel together or not at
/// all.
pub fn bedrock_body(req: &Value, safeguard_betas: &[String]) -> Value {
    let mut body = json!({ "anthropic_version": ANTHROPIC_VERSION });
    let (Some(out), Some(fields)) = (body.as_object_mut(), req.as_object()) else {
        return body;
    };
    for key in ALLOWED {
        if let Some(value) = fields.get(*key) {
            out.insert((*key).to_string(), value.clone());
        }
    }
    if out.contains_key("safeguards") {
        if safeguard_betas.is_empty() {
            out.remove("safeguards");
        } else {
            out.insert("anthropic_beta".to_string(), json!(safeguard_betas));
        }
    }
    if tracing::enabled!(tracing::Level::DEBUG) {
        let dropped: Vec<&str> = fields
            .keys()
            .map(String::as_str)
            .filter(|k| !out.contains_key(*k) && !matches!(*k, "model" | "stream"))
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
        let body = bedrock_body(
            &json!({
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
            }),
            &[],
        );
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
            bedrock_body(&json!("nonsense"), &[])["anthropic_version"],
            ANTHROPIC_VERSION
        );
    }

    #[test]
    fn sends_safeguards_with_only_their_beta() {
        let safeguards = json!([{"type": "dangerous_tool_use", "classifier_context": {"v": 1}}]);
        let betas = safeguard_betas(
            [
                "context-management-2025-06-27",
                "dangerous-tool-use-2026-09-03",
                "oauth-2025-04-20",
            ]
            .into_iter(),
        );
        let body = bedrock_body(&json!({"max_tokens": 1, "safeguards": safeguards}), &betas);
        assert_eq!(body["safeguards"], safeguards);
        assert_eq!(
            body["anthropic_beta"],
            json!(["dangerous-tool-use-2026-09-03"])
        );
    }

    #[test]
    fn safeguards_and_their_beta_travel_together() {
        let without_beta = bedrock_body(
            &json!({"max_tokens": 1, "safeguards": [{"type": "dangerous_tool_use"}]}),
            &[],
        );
        assert!(without_beta.get("safeguards").is_none());
        assert!(without_beta.get("anthropic_beta").is_none());

        let without_safeguards = bedrock_body(
            &json!({"max_tokens": 1}),
            &["dangerous-tool-use-2026-09-03".to_string()],
        );
        assert!(without_safeguards.get("anthropic_beta").is_none());
    }

    #[test]
    fn recognises_a_refusal_of_what_it_sends() {
        for refusal in [
            "safeguards: Extra inputs are not permitted",
            "ValidationException: invalid beta flag",
            "Unexpected value(s) `dangerous-tool-use-2026-09-03` for the `anthropic-beta` header",
        ] {
            assert!(refuses_safeguards(refusal), "{refusal}");
        }
        // The prefix a refusal is told by is the one requests are sent with.
        assert!(refuses_safeguards(
            &safeguard_betas(["dangerous-tool-use-2099-01-01"].into_iter())[0]
        ));
        for other in [
            "context_management requires a beta flag",
            "Items must be in alphabetical order",
            "Input is too long for requested model.",
        ] {
            assert!(!refuses_safeguards(other), "{other}");
        }
    }
}
