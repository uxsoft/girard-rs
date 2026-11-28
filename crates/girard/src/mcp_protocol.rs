//! What Girard's MCP server and clients share about the protocol's two eras:
//! the stateless 2026-07-28 revision ("modern"), where every request carries
//! its version and capabilities in `_meta`, and the `initialize` handshake of
//! 2025-11-25 and earlier ("legacy").

use base64::Engine as _;
use serde_json::{Map, Value, json};

/// The stateless revision Girard speaks.
pub const MODERN: &str = "2026-07-28";
/// The handshake revisions Girard accepts, newest first.
pub const LEGACY: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

pub const META_PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
pub const META_CLIENT_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
pub const META_CLIENT_INFO: &str = "io.modelcontextprotocol/clientInfo";
pub const META_SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";

pub const EXT_TASKS: &str = "io.modelcontextprotocol/tasks";
pub const EXT_SKILLS: &str = "io.modelcontextprotocol/skills";
pub const EXT_UI: &str = "io.modelcontextprotocol/ui";

/// A header disagrees with the message it came with.
pub const HEADER_MISMATCH: i64 = -32020;
/// The request needs a client capability it didn't declare.
#[allow(dead_code)]
pub const MISSING_CLIENT_CAPABILITY: i64 = -32021;
/// The request's protocol version isn't one the server speaks.
pub const UNSUPPORTED_VERSION: i64 = -32022;
/// The method doesn't exist.
pub const METHOD_NOT_FOUND: i64 = -32601;
/// The params are wrong, or name something unknown.
pub const INVALID_PARAMS: i64 = -32602;

pub const HEADER_PROTOCOL_VERSION: &str = "mcp-protocol-version";
pub const HEADER_METHOD: &str = "mcp-method";
pub const HEADER_NAME: &str = "mcp-name";

/// Which era a message belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Era {
    Modern,
    Legacy,
}

/// The era of a request, from its `params`: modern requests name their
/// protocol version in `_meta`.
pub fn era_of(params: &Value) -> Era {
    if version_of(params).is_some() {
        Era::Modern
    } else {
        Era::Legacy
    }
}

/// The protocol version a modern request names.
pub fn version_of(params: &Value) -> Option<&str> {
    params
        .get("_meta")
        .and_then(|m| m.get(META_PROTOCOL_VERSION))
        .and_then(Value::as_str)
}

/// The client capabilities a modern request declares; `Null` without any.
pub fn client_capabilities(params: &Value) -> &Value {
    params
        .get("_meta")
        .and_then(|m| m.get(META_CLIENT_CAPABILITIES))
        .unwrap_or(&Value::Null)
}

/// Whether a modern request's client declares the extension `id`.
pub fn client_has_extension(params: &Value, id: &str) -> bool {
    client_capabilities(params)
        .get("extensions")
        .and_then(|e| e.get(id))
        .is_some()
}

/// Girard's name and version, as `clientInfo` or `serverInfo`.
pub fn girard_info() -> Value {
    json!({ "name": "girard", "version": env!("CARGO_PKG_VERSION") })
}

/// The `_meta` a modern request from Girard carries, declaring `capabilities`.
pub fn request_meta(capabilities: Value) -> Value {
    json!({
        META_PROTOCOL_VERSION: MODERN,
        META_CLIENT_CAPABILITIES: capabilities,
        META_CLIENT_INFO: girard_info(),
    })
}

/// `params` with a modern request's `_meta` added.
pub fn with_meta(params: Value, capabilities: Value) -> Value {
    let mut map = match params {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    map.insert("_meta".into(), request_meta(capabilities));
    Value::Object(map)
}

/// A modern result: `result` marked complete, naming the server `info`.
pub fn complete(result: Value, info: Value) -> Value {
    let mut map = match result {
        Value::Object(map) => map,
        other => {
            let mut map = Map::new();
            map.insert("value".into(), other);
            map
        }
    };
    map.insert("resultType".into(), json!("complete"));
    let meta = map
        .entry("_meta")
        .or_insert_with(|| Value::Object(Map::new()));
    if let Value::Object(meta) = meta {
        meta.insert(META_SERVER_INFO.into(), info);
    }
    Value::Object(map)
}

/// The cache hint on a result Girard's server lists: never shared, never
/// kept, since what it lists changes with settings.
pub fn uncached(mut result: Value) -> Value {
    if let Value::Object(map) = &mut result {
        map.insert("ttlMs".into(), json!(0));
        map.insert("cacheScope".into(), json!("private"));
    }
    result
}

/// `value` as a header value: as is when it's plain printable ASCII,
/// otherwise `=?base64?…?=`.
pub fn header_value_encode(value: &str) -> String {
    let plain = value.bytes().all(|b| (0x20..0x7f).contains(&b))
        && !value.starts_with(' ')
        && !value.ends_with(' ')
        && !value.starts_with("=?");
    if plain {
        value.to_string()
    } else {
        format!(
            "=?base64?{}?=",
            base64::engine::general_purpose::STANDARD.encode(value)
        )
    }
}

/// A header value [`header_value_encode`] wrote; `None` when its Base64 is bad.
pub fn header_value_decode(value: &str) -> Option<String> {
    match value
        .strip_prefix("=?base64?")
        .and_then(|v| v.strip_suffix("?="))
    {
        Some(encoded) => base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok()),
        None => Some(value.to_string()),
    }
}

/// The `Mcp-Name` a modern request carries: the tool, prompt or resource it
/// names.
pub fn name_of(method: &str, params: &Value) -> Option<String> {
    let key = match method {
        "tools/call" | "prompts/get" => "name",
        "resources/read" => "uri",
        _ => return None,
    };
    params.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// Whether `error`'s code belongs to the modern revision, so a server that
/// sent it speaks it.
pub fn is_modern_error(code: i64) -> bool {
    (-32099..=-32020).contains(&code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eras_follow_meta() {
        assert_eq!(era_of(&json!({})), Era::Legacy);
        assert_eq!(era_of(&json!({ "protocolVersion": MODERN })), Era::Legacy);
        let params = with_meta(
            json!({ "name": "x" }),
            json!({ "extensions": { EXT_TASKS: {} } }),
        );
        assert_eq!(era_of(&params), Era::Modern);
        assert_eq!(version_of(&params), Some(MODERN));
        assert!(client_has_extension(&params, EXT_TASKS));
        assert!(!client_has_extension(&params, EXT_SKILLS));
        assert_eq!(params["name"], "x");
    }

    #[test]
    fn complete_marks_results() {
        let result = complete(json!({ "tools": [] }), girard_info());
        assert_eq!(result["resultType"], "complete");
        assert_eq!(result["_meta"][META_SERVER_INFO]["name"], "girard");
        assert_eq!(result["tools"], json!([]));
    }

    #[test]
    fn header_values_round_trip() {
        assert_eq!(header_value_encode("get_issue"), "get_issue");
        let odd = header_value_encode("ünïcode");
        assert!(odd.starts_with("=?base64?"));
        assert_eq!(header_value_decode(&odd).as_deref(), Some("ünïcode"));
        assert_eq!(header_value_decode("plain").as_deref(), Some("plain"));
        assert_eq!(header_value_decode("=?base64?***?="), None);
        assert!(header_value_encode(" padded").starts_with("=?base64?"));
    }

    #[test]
    fn names_come_from_params() {
        assert_eq!(
            name_of("tools/call", &json!({ "name": "t" })).as_deref(),
            Some("t")
        );
        assert_eq!(
            name_of("resources/read", &json!({ "uri": "skill://a/SKILL.md" })).as_deref(),
            Some("skill://a/SKILL.md")
        );
        assert_eq!(name_of("tools/list", &json!({})), None);
    }
}
