//! The event vocabulary every harness translates its wire protocol into.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ContentBlock {
    Text(String),
    Thinking(String),
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
}

/// An image a tool returned, e.g. a screenshot or a picture file it read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageData {
    /// MIME type, e.g. `image/png`.
    pub media_type: String,
    /// Base64-encoded bytes.
    pub data: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolResult {
    pub tool_use_id: String,
    pub content: String,
    #[serde(default)]
    pub images: Vec<ImageData>,
    pub is_error: bool,
    /// The unified hunks of a whole file written over another, when the
    /// harness tells: by the time its call is seen, the old one may be gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_input_tokens: u64,
    pub cache_creation_input_tokens: u64,
}

impl Usage {
    /// What a running total grew by since it was `prev`.
    pub fn since(&self, prev: &Usage) -> Usage {
        Usage {
            input_tokens: self.input_tokens.saturating_sub(prev.input_tokens),
            output_tokens: self.output_tokens.saturating_sub(prev.output_tokens),
            cache_read_input_tokens: self
                .cache_read_input_tokens
                .saturating_sub(prev.cache_read_input_tokens),
            cache_creation_input_tokens: self
                .cache_creation_input_tokens
                .saturating_sub(prev.cache_creation_input_tokens),
        }
    }
}

/// What a slice of the context window holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContextKind {
    Used,
    Free,
    /// Reserved, e.g. Claude Code's autocompact buffer.
    Buffer,
    /// Available on demand but not loaded into the window.
    Deferred,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContextCategory {
    pub name: String,
    pub tokens: u64,
    pub kind: ContextKind,
}

/// A titled list of what takes up context, e.g. MCP tools or memory files.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContextSection {
    pub title: String,
    /// Label and tokens, largest first.
    pub rows: Vec<(String, u64)>,
}

/// The context window as the harness reports it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ContextUsage {
    pub used: u64,
    pub limit: Option<u64>,
    pub model: Option<String>,
    /// Empty when the harness reports only a total.
    pub categories: Vec<ContextCategory>,
    pub sections: Vec<ContextSection>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResultInfo {
    pub subtype: String,
    pub is_error: bool,
    pub result: Option<String>,
    pub duration_ms: u64,
    pub num_turns: u64,
    pub usage: Usage,
}

impl ResultInfo {
    /// A command that isn't a turn finished: a success, or failed with
    /// `error`.
    pub fn ended(error: Option<String>) -> Self {
        Self {
            subtype: if error.is_some() { "error" } else { "success" }.into(),
            is_error: error.is_some(),
            result: error,
            duration_ms: 0,
            num_turns: 0,
            usage: Usage::default(),
        }
    }
}

/// Work the harness runs in the background, between or alongside turns
/// (a backgrounded shell command, a background sub-agent, a monitor).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundTask {
    pub id: String,
    /// The harness's kind of task, e.g. Claude Code's `local_bash`.
    pub kind: String,
    pub description: String,
}

/// A slash command the harness accepts in this session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlashCommand {
    pub name: String,
    pub description: String,
    pub argument_hint: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PermissionRequest {
    pub request_id: String,
    /// Claude Code tool vocabulary (`Bash`, `Edit`, `ExitPlanMode`, ...); other
    /// harnesses map their tools onto it where they can.
    pub tool_name: String,
    pub tool_use_id: Option<String>,
    pub input: Value,
    pub decision_reason: Option<String>,
    pub blocked_path: Option<String>,
    /// Rules the harness suggests persisting when the user picks "always allow".
    pub permission_suggestions: Value,
    /// The key ([`crate::unique_keys`]) of the MCP server whose tool this is.
    pub mcp_server: Option<String>,
}

impl PermissionRequest {
    /// A request to run `tool_name` with `input`, with nothing else known.
    pub fn new(request_id: impl Into<String>, tool_name: impl Into<String>, input: Value) -> Self {
        Self {
            request_id: request_id.into(),
            tool_name: tool_name.into(),
            tool_use_id: None,
            input,
            decision_reason: None,
            blocked_path: None,
            permission_suggestions: Value::Null,
            mcp_server: None,
        }
    }
}

/// An MCP server asking the user for input, through the harness.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ElicitationRequest {
    pub request_id: String,
    /// The MCP server asking.
    pub server: String,
    pub message: String,
    /// The page to complete, for a URL-mode request; else a form.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The form's JSON schema: an object whose properties are the fields.
    #[serde(default)]
    pub schema: Value,
    /// The schema's top-level properties in the order the server listed
    /// them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub property_order: Vec<String>,
    /// A heading the server gave the request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// The user's answer to an [`ElicitationRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElicitationAction {
    Accept,
    Decline,
    Cancel,
}

impl ElicitationAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accept => "accept",
            Self::Decline => "decline",
            Self::Cancel => "cancel",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// The harness is dispatching an automatically generated implementation prompt.
    ImplementationRequest {
        text: String,
    },
    Init {
        session_id: String,
        model: String,
        cwd: String,
        permission_mode: String,
        tools: Vec<String>,
        /// MCP servers the harness couldn't use: (server name, why).
        mcp_problems: Vec<(String, String)>,
    },
    /// MCP servers the harness found it couldn't use after [`Event::Init`]:
    /// (server name, why).
    McpProblems(Vec<(String, String)>),
    /// A complete assistant message (or one content block of it).
    Assistant {
        message_id: Option<String>,
        parent_tool_use_id: Option<String>,
        content: Vec<ContentBlock>,
    },
    /// Tool results fed back to the model.
    ToolResults {
        parent_tool_use_id: Option<String>,
        results: Vec<ToolResult>,
    },
    /// More of what a tool call already reported does, known only later.
    ToolInput {
        tool_use_id: String,
        input: Value,
    },
    /// Streaming partial text for the in-flight assistant message.
    TextDelta {
        parent_tool_use_id: Option<String>,
        text: String,
    },
    ThinkingDelta {
        parent_tool_use_id: Option<String>,
        text: String,
    },
    /// Model began a new streamed message.
    MessageStart {
        parent_tool_use_id: Option<String>,
    },
    /// Output tokens of model responses that finished since the previous
    /// report, as the provider counted them.
    OutputTokens {
        parent_tool_use_id: Option<String>,
        tokens: u64,
    },
    PermissionRequest(PermissionRequest),
    PermissionCancelled {
        request_id: String,
    },
    /// An MCP server asks the user for input; answer it with
    /// [`crate::AgentProcess::respond_elicitation`].
    Elicitation(ElicitationRequest),
    /// The harness rejected a control request (e.g. an unavailable mode).
    ControlError {
        error: String,
    },
    /// The slash commands available in this session.
    Commands(Vec<SlashCommand>),
    /// The harness switched permission mode on its own.
    ModeChanged {
        mode: String,
    },
    /// The conversation was cleared (`/clear`); a new `Init` follows.
    ConversationReset,
    /// The harness began a turn on its own, e.g. to act on a finished
    /// background task; its [`Event::Result`] ends it.
    TurnStarted,
    /// Everything the harness now runs in the background.
    BackgroundTasks(Vec<BackgroundTask>),
    Result(ResultInfo),
    /// How full the context window is.
    ContextUsage(ContextUsage),
    /// A requested context breakdown couldn't be read.
    ContextUsageFailed {
        error: String,
    },
    /// Any other status message (compaction, hooks, warnings...).
    System {
        subtype: String,
        raw: Value,
    },
    Stderr(String),
    /// The harness refused the reasoning effort it was started with, and
    /// exits next: why, in its words.
    EffortRefused(String),
    /// The process ended: with `code`, or killed by `signal` (Unix).
    Exited {
        code: Option<i32>,
        signal: Option<i32>,
    },
}

#[derive(Clone, Debug)]
pub enum PermissionDecision {
    Allow {
        updated_input: Value,
    },
    /// Allow and remember the decision for the rest of the session.
    AllowAlways {
        updated_input: Value,
        suggestions: Value,
    },
    Deny {
        message: String,
        interrupt: bool,
    },
}

/// A task list reported outside a tool call (Codex's turn plan, an ACP
/// plan), as a `TodoWrite` call and its result, so the transcript keeps it
/// like Claude Code's. Items are `(content, status)`, with status
/// `pending`, `in_progress` or `completed`.
pub fn todo_write_events(items: impl IntoIterator<Item = (String, String)>) -> [Event; 2] {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    // Unique across restarts too: saved transcripts index tool rows by id.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let id = format!("todos-{nanos}-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let todos: Vec<Value> = items
        .into_iter()
        .map(|(content, status)| {
            serde_json::json!({"content": content, "status": status, "activeForm": content})
        })
        .collect();
    [
        Event::Assistant {
            message_id: None,
            parent_tool_use_id: None,
            content: vec![ContentBlock::ToolUse {
                id: id.clone(),
                name: "TodoWrite".into(),
                input: serde_json::json!({ "todos": todos }),
            }],
        },
        Event::ToolResults {
            parent_tool_use_id: None,
            results: vec![ToolResult {
                tool_use_id: id,
                content: String::new(),
                images: Vec::new(),
                is_error: false,
                patch: None,
            }],
        },
    ]
}
