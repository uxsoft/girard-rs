//! The MCP Servers tools: agents list, add, change, remove and test MCP
//! servers, and ask the user for their secret values or to sign in to them.
//! Changes, secrets and sign-ins wait for the user in a card; values and
//! tokens never come back to the agent.

use serde_json::{Value, json};

use super::text_arg;
use crate::mcp::McpKind;

pub const TOOLS: &[&str] = &[
    "list_mcp_servers",
    "create_mcp_server",
    "update_mcp_server",
    "delete_mcp_server",
    "request_mcp_secrets",
    "request_mcp_sign_in",
    "test_mcp_server",
];

/// Longest server name, in characters.
const MAX_NAME_CHARS: usize = 100;
/// Longest command, argument or URL, in characters.
const MAX_FIELD_CHARS: usize = 4096;
const MAX_ARGS: usize = 64;
/// Longest secret (env var or header) name, in characters.
const MAX_SECRET_NAME_CHARS: usize = 128;
const MAX_SECRETS: usize = 32;
/// Longest reason shown to the user, in characters.
const MAX_REASON_CHARS: usize = 1000;

#[derive(Debug, PartialEq)]
pub enum McpCall {
    List,
    Create {
        /// The id to use; Wisp picks one from the name when `None`.
        id: Option<String>,
        change: McpChange,
    },
    Update {
        id: String,
        change: McpChange,
    },
    Delete {
        id: String,
        reason: Option<String>,
    },
    RequestSecrets {
        id: String,
        /// Empty for all of the server's secrets.
        names: Vec<String>,
        reason: Option<String>,
    },
    RequestSignIn {
        id: String,
        reason: Option<String>,
    },
    Test {
        id: String,
    },
}

/// The fields a create or update sets; `None` leaves a field as it is.
#[derive(Debug, Default, PartialEq)]
pub struct McpChange {
    pub name: Option<String>,
    pub kind: Option<McpKind>,
    pub command: Option<String>,
    pub args: Option<Vec<String>>,
    pub url: Option<String>,
    /// Env vars (stdio) or headers (HTTP) whose values are secret.
    pub secret_names: Option<Vec<String>>,
    /// Whether the user signs in to it with OAuth (HTTP only).
    pub oauth: Option<bool>,
    pub enabled: Option<bool>,
    /// Why the agent wants the change, shown to the user.
    pub reason: Option<String>,
}

pub const INSTRUCTIONS: &str = "Use list_mcp_servers, create_mcp_server, update_mcp_server, \
delete_mcp_server and test_mcp_server to set up and debug MCP servers; the user approves every \
change in Wisp. Never ask for secret values such as API keys or tokens in the conversation, and \
never put them in arguments, files or messages: name them in secret_names and use \
request_mcp_secrets, so the user enters them privately and they go straight to the system \
keychain. You never see the values. A remote server that answers 401 without an API key may use \
OAuth (Atlassian's https://mcp.atlassian.com/v1/mcp does, for instance): set oauth on it and use \
request_mcp_sign_in, so the user signs in in their browser; Wisp keeps and refreshes the tokens.";

pub fn description(name: &str) -> &'static str {
    match name {
        "list_mcp_servers" => {
            "List the MCP servers your harness can get: their id, name, whether they are \
    enabled, their command or URL, which secret values are set (names only), any problem, and \
    whether you may change them."
        }
        "create_mcp_server" => {
            "Add an MCP server: a local command (stdio) or a remote URL (streamable HTTP). The \
    user approves it in Wisp, and can enter the secret values named in secret_names there; you \
    never see them. Waits for the user's answer. Its tools reach you from your next turn."
        }
        "update_mcp_server" => {
            "Change an MCP server's name, command, arguments, URL, secret names, whether it \
    signs in with OAuth or whether it is enabled. The user approves the change in Wisp and can \
    enter values for new secret names. Waits for the user's answer."
        }
        "delete_mcp_server" => {
            "Remove an MCP server and its stored secret values, once the user approves. Waits \
    for the user's answer."
        }
        "request_mcp_secrets" => {
            "Ask the user to enter secret values (API keys, tokens, ...) for an MCP server. \
    They type them into Wisp, which stores them in the system keychain; you only learn which \
    ones were set. Waits for the user's answer."
        }
        "request_mcp_sign_in" => {
            "Ask the user to sign in to a remote MCP server that uses OAuth (one with oauth \
    set). Wisp opens their browser to sign in and keeps the tokens in the system keychain; you \
    never see them. Waits until the user has signed in, dismissed it, or given up. The server's \
    tools reach you from your next turn."
        }
        "test_mcp_server" => {
            "Start an MCP server with its secret values and list its tools, to check that it \
    works. On failure, returns the error and the end of its error output, with secret values \
    hidden."
        }
        _ => "",
    }
}

pub fn input_schema(name: &str) -> Value {
    let id = json!({ "type": "string", "description": "A server id from list_mcp_servers." });
    let reason = json!({
        "type": "string",
        "description": "Why, in a sentence, for the user who approves it.",
    });
    let secret_names = json!({
        "type": "array",
        "items": { "type": "string" },
        "description": "Names of the env vars (stdio) or HTTP headers whose values are secret, \
    such as GITHUB_TOKEN or Authorization. Never the values.",
    });
    let fields = |required_kind: bool| {
        let mut properties = json!({
            "name": { "type": "string", "description": "A short display name." },
            "kind": {
                "type": "string",
                "enum": ["stdio", "http"],
                "description": "stdio: a local command; http: a streamable HTTP URL.",
            },
            "command": { "type": "string", "description": "The program to run (stdio)." },
            "args": {
                "type": "array",
                "items": { "type": "string" },
                "description": "Its arguments (stdio).",
            },
            "url": { "type": "string", "description": "The server's URL (http)." },
            "oauth": {
                "type": "boolean",
                "description": "Whether the user signs in to it with OAuth in their browser \
        (http only). Then ask them with request_mcp_sign_in.",
            },
            "secret_names": secret_names.clone(),
            "reason": reason.clone(),
        });
        if required_kind {
            properties["id"] = json!({
                "type": "string",
                "description": "Optional id: letters, digits, '-' or '_'. Wisp picks one from \
            the name when left out. An assistant giving a global server's id overrides that server for \
            itself.",
            });
        } else {
            properties["id"] = id.clone();
            properties["enabled"] = json!({
                "type": "boolean",
                "description": "Turn the server on or off.",
            });
        }
        properties
    };
    match name {
        "create_mcp_server" => json!({
            "type": "object",
            "properties": fields(true),
            "required": ["name", "kind"],
        }),
        "update_mcp_server" => json!({
            "type": "object",
            "properties": fields(false),
            "required": ["id"],
        }),
        "delete_mcp_server" => json!({
            "type": "object",
            "properties": { "id": id, "reason": reason },
            "required": ["id"],
        }),
        "request_mcp_secrets" => json!({
            "type": "object",
            "properties": {
                "id": id,
                "names": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Which of the server's secret names to ask for. Leave out \
        for all of them.",
                },
                "reason": reason,
            },
            "required": ["id"],
        }),
        "request_mcp_sign_in" => json!({
            "type": "object",
            "properties": { "id": id, "reason": reason },
            "required": ["id"],
        }),
        "test_mcp_server" => json!({
            "type": "object",
            "properties": { "id": id },
            "required": ["id"],
        }),
        _ => json!({ "type": "object", "properties": {} }),
    }
}

pub fn parse(name: &str, args: &Value) -> Result<McpCall, String> {
    match name {
        "list_mcp_servers" => Ok(McpCall::List),
        "create_mcp_server" => {
            let change = change(args)?;
            if change.name.is_none() {
                return Err("`name` is required.".into());
            }
            match change.kind {
                None => return Err("`kind` is required: \"stdio\" or \"http\".".into()),
                Some(McpKind::Stdio) if change.command.is_none() => {
                    return Err("A stdio server needs a `command`.".into());
                }
                Some(McpKind::Http) if change.url.is_none() => {
                    return Err("An http server needs a `url`.".into());
                }
                _ => {}
            }
            if change.enabled.is_some() {
                return Err("New servers start enabled; leave out `enabled`.".into());
            }
            let id = text_arg(args, "id", MAX_NAME_CHARS)?;
            if let Some(id) = &id
                && !id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                return Err("`id` may only hold letters, digits, '-' or '_'.".into());
            }
            Ok(McpCall::Create { id, change })
        }
        "update_mcp_server" => {
            let id = id_arg(args)?;
            let change = change(args)?;
            let McpChange {
                name,
                kind,
                command,
                args: arguments,
                url,
                secret_names,
                oauth,
                enabled,
                reason: _,
            } = &change;
            if name.is_none()
                && kind.is_none()
                && command.is_none()
                && arguments.is_none()
                && url.is_none()
                && secret_names.is_none()
                && oauth.is_none()
                && enabled.is_none()
            {
                return Err("Give at least one field to change.".into());
            }
            Ok(McpCall::Update { id, change })
        }
        "delete_mcp_server" => Ok(McpCall::Delete {
            id: id_arg(args)?,
            reason: text_arg(args, "reason", MAX_REASON_CHARS)?,
        }),
        "request_mcp_secrets" => Ok(McpCall::RequestSecrets {
            id: id_arg(args)?,
            names: names_arg(args, "names")?.unwrap_or_default(),
            reason: text_arg(args, "reason", MAX_REASON_CHARS)?,
        }),
        "request_mcp_sign_in" => Ok(McpCall::RequestSignIn {
            id: id_arg(args)?,
            reason: text_arg(args, "reason", MAX_REASON_CHARS)?,
        }),
        "test_mcp_server" => Ok(McpCall::Test { id: id_arg(args)? }),
        _ => Err(format!("Unknown tool: {name}")),
    }
}

fn id_arg(args: &Value) -> Result<String, String> {
    text_arg(args, "id", MAX_NAME_CHARS)?
        .ok_or_else(|| "`id` needs a server id from list_mcp_servers.".into())
}

fn change(args: &Value) -> Result<McpChange, String> {
    let kind = match args.get("kind") {
        None | Some(Value::Null) => None,
        Some(Value::String(k)) if k == "stdio" => Some(McpKind::Stdio),
        Some(Value::String(k)) if k == "http" => Some(McpKind::Http),
        Some(_) => return Err("`kind` must be \"stdio\" or \"http\".".into()),
    };
    let url = text_arg(args, "url", MAX_FIELD_CHARS)?;
    if let Some(url) = &url
        && !(url.starts_with("https://") || url.starts_with("http://"))
    {
        return Err("`url` must start with https:// or http://.".into());
    }
    let arguments = match args.get("args") {
        None | Some(Value::Null) => None,
        Some(Value::Array(items)) => {
            if items.len() > MAX_ARGS {
                return Err(format!("`args` has more than {MAX_ARGS} items."));
            }
            Some(
                items
                    .iter()
                    .map(|a| match a.as_str() {
                        Some(a) if a.chars().count() <= MAX_FIELD_CHARS => Ok(a.to_string()),
                        Some(_) => Err(format!(
                            "An argument is longer than {MAX_FIELD_CHARS} characters."
                        )),
                        None => Err("`args` must be a list of text.".to_string()),
                    })
                    .collect::<Result<_, _>>()?,
            )
        }
        Some(_) => return Err("`args` must be a list of text.".into()),
    };
    let flag = |key: &str| match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(on)) => Ok(Some(*on)),
        Some(_) => Err(format!("`{key}` must be true or false.")),
    };
    let enabled = flag("enabled")?;
    let oauth = flag("oauth")?;
    Ok(McpChange {
        name: text_arg(args, "name", MAX_NAME_CHARS)?,
        kind,
        command: text_arg(args, "command", MAX_FIELD_CHARS)?,
        args: arguments,
        url,
        secret_names: names_arg(args, "secret_names")?,
        oauth,
        enabled,
        reason: text_arg(args, "reason", MAX_REASON_CHARS)?,
    })
}

/// A list of secret names, each letters, digits, `-` or `_`, without
/// duplicates.
fn names_arg(args: &Value, key: &str) -> Result<Option<Vec<String>>, String> {
    let items = match args.get(key) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Array(items)) => items,
        Some(_) => return Err(format!("`{key}` must be a list of names.")),
    };
    if items.len() > MAX_SECRETS {
        return Err(format!("`{key}` has more than {MAX_SECRETS} names."));
    }
    let mut names: Vec<String> = Vec::new();
    for item in items {
        let name = item
            .as_str()
            .map(str::trim)
            .ok_or_else(|| format!("`{key}` must be a list of names."))?;
        let valid = !name.is_empty()
            && name.chars().count() <= MAX_SECRET_NAME_CHARS
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        if !valid {
            return Err(format!(
                "`{key}` holds names, not values: use letters, digits, '-' or '_' \
(such as GITHUB_TOKEN)."
            ));
        }
        if !names.iter().any(|n| n == name) {
            names.push(name.to_string());
        }
    }
    Ok(Some(names))
}
