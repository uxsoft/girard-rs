//! The tools the local server offers: for each, what agents see of it (its
//! name, description and argument schema) and how a call's arguments become
//! a [`ToolCall`], grouped as the settings turn them on and off.

use serde_json::{Value, json};

use super::{
    DEFAULT_DOCUMENT_CHARS, MAX_DESCRIPTION_CHARS, MAX_DOCUMENT_CHARS, MAX_MESSAGE_CHARS,
    MAX_PATH_CHARS, MAX_TITLE_CHARS, ToolCall, computer_tools, graph_tools, mcp_tools,
};
use crate::kanban::Stage;

/// One of Girard's tools.
pub struct Tool {
    pub name: &'static str,
    /// What it does, as agents and the settings dialog see it.
    pub description: &'static str,
    /// The JSON schema of its arguments.
    pub schema: fn() -> Value,
    /// Its arguments as a call, or what is wrong with them.
    pub parse: fn(&Value) -> Result<ToolCall, String>,
}

impl Tool {
    /// Its MCP tool definition.
    pub fn definition(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": (self.schema)(),
        })
    }
}

/// A set of tools that settings turn on or off together.
pub struct ToolGroup {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub tools: &'static [Tool],
    /// Whether its tools only work in a project's sessions.
    pub project_only: bool,
    /// What the server's instructions say about the group, given its tools
    /// that are on.
    pub instructions: fn(&[&str]) -> Option<String>,
}

impl ToolGroup {
    pub fn has(&self, tool: &str) -> bool {
        self.tools.iter().any(|t| t.name == tool)
    }
}

/// The group of the agents' browser tools, which come from
/// chrome-devtools-mcp rather than this server.
pub const BROWSER_GROUP: &str = "browser";
/// The web search group, whose settings also pick the search provider.
pub const SEARCH_GROUP: &str = "search";
/// The group offered only to the Home brief automation's session.
pub const HOME_GROUP: &str = "home";
/// The group offered only to sessions whose harness has no question tool of
/// its own.
pub const QUESTIONS_GROUP: &str = "questions";
/// The Computer Use group.
pub const COMPUTER_GROUP: &str = "computer";

/// Most questions `ask_user` takes in one call, and options per question.
const MAX_QUESTIONS: usize = 4;
const MAX_OPTIONS: usize = 4;
/// Longest option preview `ask_user` takes, in characters.
const MAX_PREVIEW_CHARS: usize = 4000;

pub const TOOL_GROUPS: [ToolGroup; 12] = [
    ToolGroup {
        id: "intercom",
        project_only: true,
        name: "Agent Intercom",
        description: "Let agents see the other sessions in their project and message them.",
        tools: &[
            Tool {
                name: "list_sessions",
                description: "List the other live agent sessions in this Girard project: their id, title, kind \
    (ticket, orchestrator, chat), Kanban stage, status, branch and what they are working on \
    (ticket description, plan, latest request).",
                schema: no_arguments,
                parse: |_| Ok(ToolCall::List),
            },
            Tool {
                name: "send_message",
                description: "Send a message to other sessions of this project. It is delivered immediately: \
    injected into a running turn (or interrupting it), or starting a turn if the session is \
    idle. Use session ids from list_sessions, or \"all\" for every listed session.",
                schema: || send_schema("Session ids, or [\"all\"]."),
                parse: parse_send,
            },
        ],
        instructions: intercom_instructions,
    },
    ToolGroup {
        id: "tickets",
        project_only: true,
        name: "Kanban Tickets",
        description: "Let agents see their project's Kanban board and add or edit tickets that \
haven't started. Moving tickets stays with you.",
        tools: &[
            Tool {
                name: "list_tickets",
                description: "List this project's Kanban tickets in board order: their id, title, stage (backlog, \
    todo, planning, in_progress, code_review, merge, done), whether you may edit them, and their \
    description. Tickets past To Do also show their session id and branch. Tickets synced with GitHub show \
    their issue number; those started on another computer are read-only.",
                schema: || {
                    json!({
                        "type": "object",
                        "properties": {
                            "stages": {
                                "type": "array",
                                "items": { "type": "string", "enum": Stage::ALL.map(Stage::id) },
                                "description": "Only tickets in these stages. Leave out for every stage.",
                            },
                        },
                    })
                },
                parse: parse_list_tickets,
            },
            Tool {
                name: "create_ticket",
                description: "Add a ticket to the bottom of this project's Backlog column, with a title and a \
    description written as the prompt for the agent that will work on it, and optionally files to \
    attach (copied into Girard and sent with the ticket's first planning message). The user \
    decides when it moves on.",
                schema: || {
                    json!({
                        "type": "object",
                        "properties": {
                            "title": { "type": "string", "description": "A short ticket title." },
                            "description": {
                                "type": "string",
                                "description": "What should be done, written as the prompt for \
                    the agent that will plan and implement the ticket.",
                            },
                            "attachments": {
                                "type": "array",
                                "items": { "type": "string" },
                                "description": ATTACHMENT_PATHS,
                            },
                        },
                        "required": ["title", "description"],
                    })
                },
                parse: |args| {
                    Ok(ToolCall::CreateTicket {
                        title: text_arg(args, "title", MAX_TITLE_CHARS)?
                            .ok_or("`title` is required.")?,
                        description: text_arg(args, "description", MAX_DESCRIPTION_CHARS)?
                            .ok_or("`description` is required.")?,
                        attachments: list_arg(args, "attachments")?,
                    })
                },
            },
            Tool {
                name: "edit_ticket",
                description: "Change the title, description or attached files of a ticket that is still in \
    Backlog or To Do. Tickets in later stages cannot be edited; moving tickets through the board is \
    up to the user.",
                schema: || {
                    json!({
                        "type": "object",
                        "properties": {
                            "id": { "type": "string", "description": "A ticket id from list_tickets." },
                            "title": { "type": "string", "description": "The new title." },
                            "description": { "type": "string", "description": "The new description." },
                            "add_attachments": {
                                "type": "array",
                                "items": { "type": "string" },
                                "description": ATTACHMENT_PATHS,
                            },
                            "remove_attachments": {
                                "type": "array",
                                "items": { "type": "string" },
                                "description": "Attached files to remove, by the name or path list_tickets shows.",
                            },
                        },
                        "required": ["id"],
                    })
                },
                parse: parse_edit_ticket,
            },
        ],
        instructions: |tools| {
            let uses = uses(
                tools,
                &[
                    (
                        "list_tickets",
                        "list_tickets to see this project's Kanban board",
                    ),
                    ("create_ticket", "create_ticket to add Backlog tickets"),
                    (
                        "edit_ticket",
                        "edit_ticket to change tickets still in Backlog or To Do",
                    ),
                ],
            )?;
            Some(format!(
                "Use {uses}. Only the user moves tickets between columns."
            ))
        },
    },
    ToolGroup {
        id: "canvas",
        project_only: false,
        name: "Canvas",
        description: "Let agents show Markdown files and Office documents in the canvas, and read \
the text of Office documents.",
        tools: &[
            Tool {
                name: "open_markdown",
                description: "Show a Markdown file in Girard's canvas viewer, next to the conversation. It renders \
    GitHub-flavoured Markdown with tables and highlighted code, Mermaid diagrams (```mermaid \
    fences) and LaTeX math ($…$ inline, $$…$$ blocks), and reloads as the file changes. Use it \
    for reports, plans or documents you wrote for the user.",
                schema: || {
                    json!({
                        "type": "object",
                        "properties": {
                            "path": {
                                "type": "string",
                                "description": "The file, absolute or relative to your working directory.",
                            },
                        },
                        "required": ["path"],
                    })
                },
                parse: |args| {
                    Ok(ToolCall::OpenMarkdown {
                        path: text_arg(args, "path", MAX_PATH_CHARS)?
                            .ok_or("`path` is required.")?,
                    })
                },
            },
            Tool {
                name: "open_document",
                description: "Show a Word, Excel or PowerPoint document (.docx, .xlsx, .pptx) in Girard's canvas, \
next to the conversation, and get its outline: headings, sheets or slides. The preview reloads as \
the file changes. It shows content, not exact layout: Word as formatted text, Excel as a grid of \
the values last saved (formulas aren't calculated), PowerPoint as each slide's text and notes. \
Fails, saying why, if the document can't be read, for example because it is damaged or too large, \
so it also checks one you wrote.",
                schema: || {
                    json!({
                        "type": "object",
                        "properties": {
                            "path": {
                                "type": "string",
                                "description": "The file, absolute or relative to your working directory.",
                            },
                        },
                        "required": ["path"],
                    })
                },
                parse: |args| {
                    Ok(ToolCall::OpenDocument {
                        path: text_arg(args, "path", MAX_PATH_CHARS)?
                            .ok_or("`path` is required.")?,
                    })
                },
            },
            Tool {
                name: "read_document",
                description: "Read the text of a Word, Excel or PowerPoint document (.docx, .xlsx, .pptx), without \
showing it: Word as Markdown, Excel as each sheet's cells with their addresses, PowerPoint as each \
slide's text and notes. Long documents come in pages; pass the returned `next_offset` as `offset` \
for the next one.",
                schema: || {
                    json!({
                        "type": "object",
                        "properties": {
                            "path": {
                                "type": "string",
                                "description": "The file, absolute or relative to your working directory.",
                            },
                            "offset": {
                                "type": "integer",
                                "minimum": 0,
                                "description": "The character to start at (default 0).",
                            },
                            "max_chars": {
                                "type": "integer",
                                "minimum": 1,
                                "maximum": MAX_DOCUMENT_CHARS,
                                "description": format!(
                                    "Most characters to return (default {DEFAULT_DOCUMENT_CHARS})."
                                ),
                            },
                        },
                        "required": ["path"],
                    })
                },
                parse: |args| {
                    Ok(ToolCall::ReadDocument {
                        path: text_arg(args, "path", MAX_PATH_CHARS)?
                            .ok_or("`path` is required.")?,
                        offset: count_arg(args, "offset")?.unwrap_or(0),
                        max_chars: count_arg(args, "max_chars")?
                            .unwrap_or(DEFAULT_DOCUMENT_CHARS)
                            .clamp(1, MAX_DOCUMENT_CHARS),
                    })
                },
            },
        ],
        instructions: |tools| {
            let uses = [
                (
                    "open_markdown",
                    "Use open_markdown to show the user a Markdown file you wrote, such as a \
report, plan or document, in Girard's canvas next to the conversation.",
                ),
                (
                    "open_document",
                    "Use open_document to show the user a Word, Excel or PowerPoint document \
there, and read_document to read one's text.",
                ),
            ];
            let uses: Vec<&str> = uses
                .into_iter()
                .filter(|(tool, _)| tools.contains(tool))
                .map(|(_, use_it)| use_it)
                .collect();
            (!uses.is_empty()).then(|| uses.join(" "))
        },
    },
    ToolGroup {
        id: QUESTIONS_GROUP,
        project_only: false,
        name: "Questions",
        description: "Let agents whose harness has no question tool of its own \
(GitHub Copilot CLI) ask you multiple-choice questions in a card.",
        tools: &[Tool {
            name: "ask_user",
            description: "Ask the user 1 to 4 multiple-choice questions, shown as a card in the \
    conversation. The user picks options or types an answer of their own. Waits for the answer and \
    returns it keyed by question: the chosen option labels, comma-separated when several are \
    picked, or the user's own text.",
            schema: ask_user_schema,
            parse: parse_ask_user,
        }],
        instructions: |tools| {
            tools.contains(&"ask_user").then(|| {
                "Use ask_user to ask the user questions with choices instead of asking in plain \
text: Girard shows them in a card and waits for the answer."
                    .into()
            })
        },
    },
    ToolGroup {
        id: BROWSER_GROUP,
        project_only: true,
        name: "Browser",
        description: "Give agents Chrome DevTools (chrome-devtools-mcp, needs \
Node.js) in Girard's built-in browser. Pages they open show in the canvas; they only see the tabs \
they opened.",
        tools: &[],
        // Said by `instructions` when the browser tools are on.
        instructions: |_| None,
    },
    ToolGroup {
        id: SEARCH_GROUP,
        project_only: false,
        name: "Web Search",
        description: "Let agents search the web through DuckDuckGo or Serper \
(Google). Sessions on GitHub Copilot or an OpenAI-compatible endpoint rely on it, since their \
harness's own web search doesn't work there.",
        tools: &[Tool {
            name: "web_search",
            description: "Search the web. Returns titles, URLs and snippets of the top results; read \
    promising pages with your fetch tool or the browser.",
            schema: || {
                json!({
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "What to search for." },
                        "max_results": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": web_search::MAX_RESULTS,
                            "description": format!(
                                "How many results to return; {} when left out.",
                                web_search::DEFAULT_RESULTS
                            ),
                        },
                    },
                    "required": ["query"],
                })
            },
            parse: |args| {
                Ok(ToolCall::WebSearch {
                    query: text_arg(args, "query", 1000)?.ok_or("`query` is required.")?,
                    max_results: match args.get("max_results") {
                        None | Some(Value::Null) => web_search::DEFAULT_RESULTS,
                        Some(value) => value
                            .as_u64()
                            .ok_or("`max_results` must be a whole number.")?
                            .clamp(1, web_search::MAX_RESULTS as u64)
                            as usize,
                    },
                })
            },
        }],
        instructions: |tools| {
            tools.contains(&"web_search").then(|| {
                "Use web_search to search the web for current information and sources.".into()
            })
        },
    },
    ToolGroup {
        id: "skills",
        project_only: false,
        name: "Global Skills",
        description: "Let agents list the global skills and create or update \
them and their supporting files. Deleting skills stays with you.",
        tools: &[
            Tool {
                name: "list_skills",
                description: "List Girard's global skills: their name, description, whether they are on, \
    the path of their SKILL.md file and their supporting files.",
                schema: no_arguments,
                parse: |_| Ok(ToolCall::ListSkills),
            },
            Tool {
                name: "save_skill",
                description: "Create or update a global Girard skill: its SKILL.md and supporting files \
    in the skill's folder, such as scripts, templates or reference documents. A skill you create is \
    allowed for you until the user turns it off. For an existing skill, leave out `description` or \
    `body` to keep them, and pass only the `files` to change.",
                schema: || {
                    json!({
                        "type": "object",
                        "properties": {
                            "name": {
                                "type": "string",
                                "description": "Lowercase letters, digits and dashes, like `release-notes`.",
                            },
                            "description": {
                                "type": "string",
                                "description": "One line saying what the skill does and when to use it. Required for a new skill.",
                            },
                            "body": {
                                "type": "string",
                                "description": "The skill's Markdown instructions, without front matter. Required for a new skill.",
                            },
                            "files": {
                                "type": "object",
                                "description": "Supporting text files by path relative to the skill's folder, like `scripts/check.sh`. A null value removes that file.",
                                "additionalProperties": { "type": ["string", "null"] },
                            },
                        },
                        "required": ["name"],
                    })
                },
                parse: parse_save_skill,
            },
        ],
        instructions: |tools| {
            let list = tools.contains(&"list_skills");
            let save = tools.contains(&"save_skill");
            if !list && !save {
                return None;
            }
            let mut text = String::from("Girard keeps global skills, shared across conversations.");
            if list {
                text.push_str(" Use list_skills to see them.");
            }
            if save {
                text.push_str(
                    " Use save_skill to create or update one, including supporting files in its \
folder; a skill you create is yours to use.",
                );
            }
            Some(text)
        },
    },
    ToolGroup {
        id: "wakeups",
        project_only: false,
        name: "Wake-up Calls",
        description: "Let agents schedule a message to themselves for later, to \
continue work after waiting — for example until a new hire appears in HR systems.",
        tools: &[
            Tool {
                name: "schedule_wakeup",
                description: "Schedule a wake-up call: at the given time Girard sends your note back to you as a \
    message, starting a turn, so you can continue work that had to wait (for example until a new \
    hire appears in the HR systems). Give `at` or `in_minutes`. Write the note for your future self: \
    what you were waiting for and how to continue. Wake-up calls survive Girard restarts; one that \
    falls due while Girard is closed arrives when it starts again. To wait again, schedule another.",
                schema: || {
                    json!({
                        "type": "object",
                        "properties": {
                            "at": {
                                "type": "string",
                                "description": "When to wake up: a date and time in the user's time \
                    zone, like 2026-10-10T09:00, or with an offset, like 2026-10-10T09:00+02:00.",
                            },
                            "in_minutes": {
                                "type": "integer",
                                "minimum": 1,
                                "description": "Or: how many minutes from now.",
                            },
                            "message": {
                                "type": "string",
                                "description": "Your note to your future self, sent back verbatim: \
                    what you were waiting for and how to continue.",
                            },
                        },
                        "required": ["message"],
                    })
                },
                parse: parse_schedule_wakeup,
            },
            Tool {
                name: "list_wakeups",
                description: "List the wake-up calls you scheduled that haven't arrived yet: their id, when they \
    are due and your note, with the current time.",
                schema: no_arguments,
                parse: |_| Ok(ToolCall::ListWakeups),
            },
            Tool {
                name: "cancel_wakeup",
                description: "Cancel a wake-up call you scheduled, by its id from list_wakeups.",
                schema: || {
                    json!({
                        "type": "object",
                        "properties": {
                            "id": { "type": "string", "description": "A wake-up call id from list_wakeups." },
                        },
                        "required": ["id"],
                    })
                },
                parse: |args| {
                    Ok(ToolCall::CancelWakeup {
                        id: text_arg(args, "id", 100)?
                            .ok_or("`id` needs a wake-up call id from list_wakeups.")?,
                    })
                },
            },
        ],
        instructions: |tools| {
            let uses = uses(
                tools,
                &[
                    (
                        "schedule_wakeup",
                        "schedule_wakeup to have Girard message you again at a later time, for \
example the next day once something you wait for has happened",
                    ),
                    ("list_wakeups", "list_wakeups to see the ones you scheduled"),
                    ("cancel_wakeup", "cancel_wakeup to cancel one"),
                ],
            )?;
            Some(format!(
                "Use {uses}. Wake-up calls survive Girard restarts; one that falls due while Girard is \
closed arrives when it starts again. It is now {} in the user's time zone.",
                crate::wakeups::now_description()
            ))
        },
    },
    ToolGroup {
        id: HOME_GROUP,
        project_only: false,
        name: "Home Brief",
        description: "Let the Home brief automation publish your day (calendar, what needs \
you, what to keep an eye on) to Home. Only that automation's runs get it.",
        tools: &[Tool {
            name: "publish_home_brief",
            description: "Publish the user's Home brief, which replaces the one Home shows. Call it \
once per run, with everything the instructions ask for; when Microsoft 365 can't be read, publish with \
status \"error\" and the error. Times are ISO 8601 with an offset.",
            schema: home_brief_schema,
            parse: |args| crate::home::parse_brief(args.clone()).map(ToolCall::PublishHomeBrief),
        }],
        instructions: |tools| {
            (!tools.is_empty()).then(|| {
                "Use publish_home_brief once, at the end of the run, to show the brief on \
the user's Home."
                    .into()
            })
        },
    },
    ToolGroup {
        id: "mcp",
        project_only: false,
        name: "MCP Servers",
        description: "Let agents add, change, remove and test MCP servers, and ask you for \
secret values. Every change needs your approval; agents never see secret values.",
        tools: mcp_tools::TOOLS,
        instructions: |tools| (!tools.is_empty()).then(|| mcp_tools::INSTRUCTIONS.into()),
    },
    ToolGroup {
        id: graph_tools::GROUP,
        project_only: false,
        name: "Microsoft 365",
        description: "Let agents read your Outlook mail and calendar, Teams chats, channels and \
meeting transcripts, OneDrive and SharePoint files, people and tasks, through the Entra app you set \
up in Settings › Microsoft 365. Sending, posting and changes need your approval.",
        tools: graph_tools::TOOLS,
        instructions: graph_tools::instructions,
    },
    ToolGroup {
        id: COMPUTER_GROUP,
        project_only: false,
        name: "Computer Use",
        description: "Let agents see your screen and control the mouse and keyboard in apps you \
approve for each task. Girard shows while it runs; click or type in Girard to stop it.",
        tools: computer_tools::TOOLS,
        instructions: |tools| (!tools.is_empty()).then(|| computer_tools::INSTRUCTIONS.into()),
    },
];

fn home_brief_schema() -> Value {
    let source = json!({ "type": "string", "enum": ["email", "teams", "meeting"] });
    let text = |description: &str| json!({ "type": "string", "description": description });
    json!({
        "type": "object",
        "properties": {
            "status": { "type": "string", "enum": ["ok", "error"], "description": "\"error\" when Microsoft 365 couldn't be read." },
            "error": text("Why Microsoft 365 couldn't be read; needed with status \"error\"."),
            "headline": text("One sentence on what matters most today."),
            "events": {
                "type": "array",
                "maxItems": 40,
                "description": "Today's calendar events.",
                "items": {
                    "type": "object",
                    "properties": {
                        "id": text("The event id."),
                        "title": text("The subject."),
                        "start": text("ISO 8601 with offset."),
                        "end": text("ISO 8601 with offset."),
                        "all_day": { "type": "boolean" },
                        "cancelled": { "type": "boolean" },
                        "location": text("Room or place."),
                        "join_url": text("The online meeting's https join link."),
                        "people": text("Attendees, shortened: \"Petra, Martin +4\"."),
                        "prep": text("One sentence on what to read or do first."),
                    },
                    "required": ["id", "title", "start", "end"],
                },
            },
            "needs_you": {
                "type": "array",
                "maxItems": 8,
                "description": "What waits on the user, most urgent first.",
                "items": {
                    "type": "object",
                    "properties": {
                        "id": text("The message id, stable across runs."),
                        "source": source,
                        "title": text("An imperative of under 10 words."),
                        "from": text("The sender's display name."),
                        "at": text("When it arrived, ISO 8601 with offset."),
                        "quote": text("Up to 25 words of the ask."),
                        "due": text("When it's needed, in words: \"before 10:30\"."),
                        "link": text("The https webLink or webUrl the tool returned."),
                    },
                    "required": ["id", "source", "title"],
                },
            },
            "watch": {
                "type": "array",
                "maxItems": 6,
                "description": "Things to keep an eye on that need no answer yet.",
                "items": {
                    "type": "object",
                    "properties": { "text": text("One sentence."), "source": source },
                    "required": ["text"],
                },
            },
            "skipped": { "type": "integer", "minimum": 0, "description": "Newsletters and notifications left out." },
        },
    })
}

/// The tool named `name`, in any group.
pub fn tool(name: &str) -> Option<&'static Tool> {
    TOOL_GROUPS
        .iter()
        .flat_map(|g| g.tools)
        .find(|t| t.name == name)
}

/// The server's instructions for a session offered `tools`, and the
/// browser tools when `browser`.
pub(super) fn instructions(tools: &[&str], browser: bool) -> String {
    TOOL_GROUPS
        .iter()
        .filter_map(|group| {
            if group.id == BROWSER_GROUP {
                return browser.then(|| {
                    format!(
                        "Your `{}` MCP tools (Chrome DevTools) drive Girard's built-in \
browser: pages you open with new_page appear in the canvas next to the conversation, where the \
user can see and use them. You only see pages you opened. Servers you start listen on this \
computer's localhost, even inside a sandbox, so open them with new_page at \
http://localhost:<port>.",
                        super::BROWSER_SERVER_NAME
                    )
                });
            }
            let on: Vec<&str> = tools.iter().copied().filter(|t| group.has(t)).collect();
            (group.instructions)(&on)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The intercom group's instructions for its tools that are on.
fn intercom_instructions(tools: &[&str]) -> Option<String> {
    let reach = "a message reaches the session immediately, interrupting its turn if needed.";
    let text = match (
        tools.contains(&"list_sessions"),
        tools.contains(&"send_message"),
    ) {
        (true, true) => format!(
            "Use list_sessions to see what they are working on and send_message to message \
them; {reach}"
        ),
        (true, false) => "Use list_sessions to see what they are working on.".into(),
        (false, true) => format!("Use send_message to message them; {reach}"),
        (false, false) => return None,
    };
    Some(format!(
        "Girard runs other agent sessions in this project alongside you. {text}"
    ))
}

/// "a, b and c" of the uses of `tools` that are on; `None` when none is.
fn uses(tools: &[&str], uses: &[(&str, &str)]) -> Option<String> {
    let uses: Vec<&str> = uses
        .iter()
        .filter(|(tool, _)| tools.contains(tool))
        .map(|(_, use_)| *use_)
        .collect();
    let (last, rest) = uses.split_last()?;
    Some(if rest.is_empty() {
        last.to_string()
    } else {
        format!("{} and {last}", rest.join(", "))
    })
}

fn no_arguments() -> Value {
    json!({ "type": "object", "properties": {} })
}

fn send_schema(to: &str) -> Value {
    json!({
        "type": "object",
        "properties": {
            "to": {
                "type": "array",
                "items": { "type": "string" },
                "description": to,
            },
            "message": {
                "type": "string",
                "description": "The message, written for the receiving agent.",
            },
        },
        "required": ["to", "message"],
    })
}

/// A message to the sessions that `to` names.
fn parse_send(args: &Value) -> Result<ToolCall, String> {
    let to = match args.get("to") {
        Some(Value::String(id)) => vec![id.clone()],
        Some(Value::Array(ids)) => ids
            .iter()
            .filter_map(|id| id.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    };
    if to.is_empty() {
        return Err("`to` needs at least one session id, or \"all\".".into());
    }
    let message = args
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if message.is_empty() {
        return Err("`message` cannot be empty.".into());
    }
    if message.chars().count() > MAX_MESSAGE_CHARS {
        return Err(format!(
            "`message` is longer than {MAX_MESSAGE_CHARS} characters."
        ));
    }
    Ok(ToolCall::Send { to, message })
}

fn ask_user_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "questions": {
                "type": "array",
                "minItems": 1,
                "maxItems": MAX_QUESTIONS,
                "description": "The questions, asked one after another.",
                "items": {
                    "type": "object",
                    "properties": {
                        "question": {
                            "type": "string",
                            "description": "The complete question, ending with a question mark.",
                        },
                        "header": {
                            "type": "string",
                            "description": "A very short label shown above it, like \"Auth method\".",
                        },
                        "options": {
                            "type": "array",
                            "minItems": 2,
                            "maxItems": MAX_OPTIONS,
                            "description": "The choices. The user can also type an answer of their own.",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "label": {
                                        "type": "string",
                                        "description": "The choice, in 1 to 5 words.",
                                    },
                                    "description": {
                                        "type": "string",
                                        "description": "What choosing it means.",
                                    },
                                    "preview": {
                                        "type": "string",
                                        "description": "Optional: what the option would look \
                                            like, such as an ASCII mockup or a code snippet, shown \
                                            in monospace beside the options.",
                                    },
                                },
                                "required": ["label"],
                            },
                        },
                        "multiSelect": {
                            "type": "boolean",
                            "description": "Whether the user may pick several options.",
                        },
                    },
                    "required": ["question", "options"],
                },
            },
        },
        "required": ["questions"],
    })
}

/// The questions as the question card reads them, with only the keys it
/// knows.
fn parse_ask_user(args: &Value) -> Result<ToolCall, String> {
    let questions = match args.get("questions") {
        Some(Value::Array(questions)) if !questions.is_empty() => questions,
        Some(Value::Array(_)) | None | Some(Value::Null) => {
            return Err("`questions` needs at least one question.".into());
        }
        Some(_) => return Err("`questions` must be a list of questions.".into()),
    };
    if questions.len() > MAX_QUESTIONS {
        return Err(format!("Ask at most {MAX_QUESTIONS} questions at a time."));
    }
    // Answers are keyed by question text, so no two may share it.
    let mut texts: Vec<String> = Vec::new();
    let questions = questions
        .iter()
        .enumerate()
        .map(|(q, question)| {
            let at = |key: &str| format!("questions[{q}].{key}");
            if !question.is_object() {
                return Err(format!("`questions[{q}]` must be an object."));
            }
            let text = text_arg(question, "question", 1000)
                .map_err(|e| e.replace("`question`", &format!("`{}`", at("question"))))?
                .ok_or_else(|| format!("`{}` is required.", at("question")))?;
            if texts.contains(&text) {
                return Err(format!(
                    "`questions[{q}]` repeats the question \"{text}\"; give each question its own text."
                ));
            }
            texts.push(text.clone());
            let header = text_arg(question, "header", 50)
                .map_err(|e| e.replace("`header`", &format!("`{}`", at("header"))))?
                .unwrap_or_default();
            let multi = match question.get("multiSelect") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(multi)) => *multi,
                Some(_) => return Err(format!("`{}` must be true or false.", at("multiSelect"))),
            };
            let options = match question.get("options") {
                Some(Value::Array(options)) => options,
                _ => return Err(format!("`{}` must be a list of options.", at("options"))),
            };
            if !(2..=MAX_OPTIONS).contains(&options.len()) {
                return Err(format!(
                    "`{}` needs 2 to {MAX_OPTIONS} options.",
                    at("options")
                ));
            }
            let mut labels: Vec<String> = Vec::new();
            let options = options
                .iter()
                .enumerate()
                .map(|(o, option)| {
                    let at = |key: &str| format!("questions[{q}].options[{o}].{key}");
                    let label = text_arg(option, "label", 200)
                        .map_err(|e| e.replace("`label`", &format!("`{}`", at("label"))))?
                        .ok_or_else(|| format!("`{}` is required.", at("label")))?;
                    if labels.contains(&label) {
                        return Err(format!(
                            "`questions[{q}]` has two options labelled \"{label}\"."
                        ));
                    }
                    labels.push(label.clone());
                    let description = text_arg(option, "description", 1000)
                        .map_err(|e| {
                            e.replace("`description`", &format!("`{}`", at("description")))
                        })?
                        .unwrap_or_default();
                    let mut parsed = json!({ "label": label, "description": description });
                    // Kept as written: a mockup's leading spaces matter.
                    match option.get("preview") {
                        None | Some(Value::Null) => {}
                        Some(Value::String(preview)) if preview.trim().is_empty() => {}
                        Some(Value::String(preview)) => {
                            if preview.chars().count() > MAX_PREVIEW_CHARS {
                                return Err(format!(
                                    "`{}` is longer than {MAX_PREVIEW_CHARS} characters.",
                                    at("preview")
                                ));
                            }
                            parsed["preview"] = preview.trim_end().into();
                        }
                        Some(_) => return Err(format!("`{}` must be text.", at("preview"))),
                    }
                    Ok(parsed)
                })
                .collect::<Result<Vec<_>, String>>()?;
            Ok(json!({
                "question": text,
                "header": header,
                "options": options,
                "multiSelect": multi,
            }))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(ToolCall::AskUser {
        questions: json!({ "questions": questions }),
    })
}

fn parse_list_tickets(args: &Value) -> Result<ToolCall, String> {
    let stages = match args.get("stages") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(ids)) => ids
            .iter()
            .map(|id| {
                id.as_str().and_then(Stage::from_id).ok_or_else(|| {
                    format!(
                        "Unknown stage {id}. Use {}.",
                        Stage::ALL.map(Stage::id).join(", ")
                    )
                })
            })
            .collect::<Result<_, _>>()?,
        Some(_) => return Err("`stages` must be a list of stage names.".into()),
    };
    Ok(ToolCall::ListTickets { stages })
}

fn parse_edit_ticket(args: &Value) -> Result<ToolCall, String> {
    let id = args
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or("`id` needs a ticket id from list_tickets.")?
        .to_string();
    let title = text_arg(args, "title", MAX_TITLE_CHARS)?;
    let description = text_arg(args, "description", MAX_DESCRIPTION_CHARS)?;
    let add_attachments = list_arg(args, "add_attachments")?;
    let remove_attachments = list_arg(args, "remove_attachments")?;
    if title.is_none()
        && description.is_none()
        && add_attachments.is_empty()
        && remove_attachments.is_empty()
    {
        return Err("Give a new `title` or `description`, or attachments to add or remove.".into());
    }
    Ok(ToolCall::EditTicket {
        id,
        title,
        description,
        add_attachments,
        remove_attachments,
    })
}

/// How the ticket tools describe the files they attach.
const ATTACHMENT_PATHS: &str = "Paths of files in your working directory to attach, absolute or \
    relative to it. Girard keeps copies; pictures are sent for the agent to see.";

/// The list of texts `key`, at most a ticket's worth of attachments; empty
/// when left out.
fn list_arg(args: &Value, key: &str) -> Result<Vec<String>, String> {
    let items = match args.get(key) {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(items)) => items,
        Some(_) => return Err(format!("`{key}` must be a list of texts.")),
    };
    let max = crate::kanban::attachments::MAX_ATTACHMENTS;
    if items.len() > max {
        return Err(format!("`{key}` holds more than {max} entries."));
    }
    items
        .iter()
        .map(|item| match item.as_str().map(str::trim) {
            Some(text) if !text.is_empty() && text.len() <= 4096 => Ok(text.to_string()),
            _ => Err(format!("`{key}` must hold non-empty texts.")),
        })
        .collect()
}

fn parse_save_skill(args: &Value) -> Result<ToolCall, String> {
    let name =
        text_arg(args, "name", crate::skills::MAX_NAME_CHARS)?.ok_or("`name` is required.")?;
    crate::skills::validate_name(&name).map_err(|e| e.to_string())?;
    let description = text_arg(args, "description", crate::skills::MAX_DESCRIPTION_CHARS)?;
    let body = text_arg(args, "body", crate::skills::MAX_FILE_BYTES)?;
    let files: std::collections::BTreeMap<String, Option<String>> = match args.get("files") {
        None | Some(Value::Null) => Default::default(),
        Some(Value::Object(files)) => files
            .iter()
            .map(|(path, text)| match text {
                Value::String(text) => Ok((path.clone(), Some(text.clone()))),
                Value::Null => Ok((path.clone(), None)),
                _ => Err(format!(
                    "`files.{path}` must be text, or null to remove it."
                )),
            })
            .collect::<Result<_, String>>()?,
        Some(_) => return Err("`files` must map paths to text.".into()),
    };
    if description.is_none() && body.is_none() && files.is_empty() {
        return Err("Give `description` and `body`, `files`, or both.".into());
    }
    Ok(ToolCall::SaveSkill {
        name,
        description,
        body,
        files,
    })
}

fn parse_schedule_wakeup(args: &Value) -> Result<ToolCall, String> {
    let at = text_arg(args, "at", 100)?;
    let in_minutes = match args.get("in_minutes") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_u64()
                .filter(|m| *m > 0)
                .ok_or("`in_minutes` must be a whole number of minutes, at least 1.")?,
        ),
    };
    match (&at, in_minutes) {
        (Some(_), Some(_)) => return Err("Give either `at` or `in_minutes`, not both.".into()),
        (None, None) => return Err("Give `at` or `in_minutes`.".into()),
        _ => {}
    }
    Ok(ToolCall::ScheduleWakeup {
        at,
        in_minutes,
        message: text_arg(args, "message", MAX_MESSAGE_CHARS)?.ok_or("`message` is required.")?,
    })
}

/// The whole number argument `key`; `None` when left out.
fn count_arg(args: &Value, key: &str) -> Result<Option<usize>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| format!("`{key}` must be a whole number.")),
    }
}

/// The trimmed text argument `key`; `None` when left out.
pub(super) fn text_arg(args: &Value, key: &str, max: usize) -> Result<Option<String>, String> {
    let text = match args.get(key) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(text)) => text.trim(),
        Some(_) => return Err(format!("`{key}` must be text.")),
    };
    if text.is_empty() {
        return Err(format!("`{key}` cannot be empty."));
    }
    if text.chars().count() > max {
        return Err(format!("`{key}` is longer than {max} characters."));
    }
    Ok(Some(text.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_has_one_spec() {
        let names: Vec<&str> = TOOL_GROUPS
            .iter()
            .flat_map(|g| g.tools)
            .map(|t| t.name)
            .collect();
        for name in &names {
            assert_eq!(names.iter().filter(|n| *n == name).count(), 1, "{name}");
            let tool = tool(name).unwrap();
            assert!(!tool.description.is_empty(), "{name}");
            assert_eq!((tool.schema)()["type"], "object", "{name}");
        }
    }
}
