//! The browser tools: agents open pages in Girard's built-in browser, read
//! them and use them (see `crate::canvas::browser::agent`).

use std::time::Duration;

use serde_json::{Value, json};

use super::{
    ToolCall,
    tools::{Tool, no_arguments, text_arg},
};
use crate::computer_use::keys::{Combo, parse_combo};

const MAX_URL_CHARS: usize = 100_000;
/// Longest text `browser_fill` enters.
const MAX_TEXT_CHARS: usize = 100_000;
const MAX_FUNCTION_CHARS: usize = 100_000;
const MAX_KEYS_CHARS: usize = 100;
/// Longest text `browser_wait_for` looks for.
const MAX_WAIT_CHARS: usize = 1000;
const MAX_WAIT_SECS: u64 = 120;
const DEFAULT_WAIT_SECS: u64 = 30;
/// Widest and tallest viewport `browser_emulate` sets.
const MAX_VIEWPORT: u64 = 10_000;

/// Where `browser_navigate` goes.
#[derive(Clone, Debug, PartialEq)]
pub enum Destination {
    Url(String),
    Back,
    Forward,
    Reload { ignore_cache: bool },
}

/// The viewport `browser_emulate` sets.
#[derive(Clone, Debug, PartialEq)]
pub enum Viewport {
    /// The size of the canvas tab.
    Reset,
    Size {
        width: u32,
        height: u32,
        mobile: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorScheme {
    Auto,
    Light,
    Dark,
}

/// One browser tool call. `page` is the page's id, or `None` for the one
/// used last; elements are the numbers of a snapshot's refs.
#[derive(Clone, Debug, PartialEq)]
pub enum BrowserCall {
    Open {
        url: String,
    },
    Pages,
    Close {
        page: Option<u32>,
    },
    Navigate {
        page: Option<u32>,
        to: Destination,
    },
    Snapshot {
        page: Option<u32>,
        element: Option<u64>,
    },
    Screenshot {
        page: Option<u32>,
        element: Option<u64>,
        full_page: bool,
    },
    Click {
        element: u64,
        double: bool,
    },
    Hover {
        element: u64,
    },
    Drag {
        from: u64,
        to: u64,
    },
    Fill {
        element: u64,
        value: String,
    },
    PressKey {
        page: Option<u32>,
        element: Option<u64>,
        combo: Combo,
    },
    Evaluate {
        page: Option<u32>,
        function: String,
        elements: Vec<u64>,
    },
    WaitFor {
        page: Option<u32>,
        text: String,
        timeout: Duration,
    },
    Console {
        page: Option<u32>,
        errors_only: bool,
    },
    Network {
        page: Option<u32>,
        request: Option<u64>,
    },
    Emulate {
        page: Option<u32>,
        viewport: Option<Viewport>,
        color_scheme: Option<ColorScheme>,
    },
    Dialog {
        page: Option<u32>,
        accept: bool,
        text: Option<String>,
    },
}

fn call(c: BrowserCall) -> Result<ToolCall, String> {
    Ok(ToolCall::Browser(c))
}

pub const TOOLS: &[Tool] = &[
    Tool {
        name: "browser_open",
        description: "Open a URL in a new page of Girard's built-in browser, shown to the user as \
a canvas tab, and wait for it to load.",
        schema: || schema(&["url"], json!({ "url": url_schema() })),
        parse: |args| {
            call(BrowserCall::Open {
                url: text_arg(args, "url", MAX_URL_CHARS)?.ok_or("`url` is required.")?,
            })
        },
    },
    Tool {
        name: "browser_pages",
        description: "List the pages you opened, and popups they opened, with their ids. The \
user's own pages aren't listed.",
        schema: no_arguments,
        parse: |_| call(BrowserCall::Pages),
    },
    Tool {
        name: "browser_close",
        description: "Close one of your pages.",
        schema: || schema(&[], json!({ "page": page_schema() })),
        parse: |args| {
            call(BrowserCall::Close {
                page: page_arg(args)?,
            })
        },
    },
    Tool {
        name: "browser_navigate",
        description: "Take a page to a URL, back, forward, or reload it, and wait for it to load. \
Give either url or action.",
        schema: || {
            schema(
                &[],
                json!({
                    "url": url_schema(),
                    "action": { "type": "string", "enum": ["back", "forward", "reload"] },
                    "ignore_cache": {
                        "type": "boolean",
                        "description": "Reload without the browser's cache.",
                    },
                    "page": page_schema(),
                }),
            )
        },
        parse: parse_navigate,
    },
    Tool {
        name: "browser_snapshot",
        description: "Read a page as text: its accessibility tree, with a ref for each element \
that the other tools take. Prefer it to a screenshot for reading and for finding elements. Refs \
last until the page navigates or removes the element.",
        schema: || {
            schema(
                &[],
                json!({
                    "ref": ref_schema("Read only this element and what is in it."),
                    "page": page_schema(),
                }),
            )
        },
        parse: |args| {
            call(BrowserCall::Snapshot {
                page: page_arg(args)?,
                element: ref_arg(args, "ref")?,
            })
        },
    },
    Tool {
        name: "browser_screenshot",
        description: "Take a screenshot of what a page shows, of the whole page, or of one \
element, to see how it looks.",
        schema: || {
            schema(
                &[],
                json!({
                    "full_page": {
                        "type": "boolean",
                        "description": "The whole page rather than the part in view.",
                    },
                    "ref": ref_schema("Only this element."),
                    "page": page_schema(),
                }),
            )
        },
        parse: |args| {
            let element = ref_arg(args, "ref")?;
            let full_page = flag(args, "full_page")?;
            if full_page && element.is_some() {
                return Err("Give either `full_page` or `ref`.".into());
            }
            call(BrowserCall::Screenshot {
                page: page_arg(args)?,
                element,
                full_page,
            })
        },
    },
    Tool {
        name: "browser_click",
        description: "Click an element, scrolling it into view first.",
        schema: || {
            schema(
                &["ref"],
                json!({
                    "ref": ref_schema("The element to click."),
                    "double": { "type": "boolean", "description": "Double-click." },
                }),
            )
        },
        parse: |args| {
            call(BrowserCall::Click {
                element: required_ref(args, "ref")?,
                double: flag(args, "double")?,
            })
        },
    },
    Tool {
        name: "browser_hover",
        description: "Move the pointer over an element, as for a menu or tooltip.",
        schema: || {
            schema(
                &["ref"],
                json!({ "ref": ref_schema("The element to hover.") }),
            )
        },
        parse: |args| {
            call(BrowserCall::Hover {
                element: required_ref(args, "ref")?,
            })
        },
    },
    Tool {
        name: "browser_drag",
        description: "Drag one element onto another.",
        schema: || {
            schema(
                &["from_ref", "to_ref"],
                json!({
                    "from_ref": ref_schema("The element to drag."),
                    "to_ref": ref_schema("The element to drop it on."),
                }),
            )
        },
        parse: |args| {
            call(BrowserCall::Drag {
                from: required_ref(args, "from_ref")?,
                to: required_ref(args, "to_ref")?,
            })
        },
    },
    Tool {
        name: "browser_fill",
        description: "Set a form field, replacing what it has: text for an input or text area, \
an option's label or value for a select, \"true\" or \"false\" for a checkbox or radio button.",
        schema: || {
            schema(
                &["ref", "value"],
                json!({
                    "ref": ref_schema("The field."),
                    "value": { "type": "string", "description": "Empty to clear the field." },
                }),
            )
        },
        parse: |args| {
            // Kept as it is: spaces at the ends may matter.
            let value = match args.get("value") {
                Some(Value::String(value)) => value.clone(),
                Some(value @ (Value::Bool(_) | Value::Number(_))) => value.to_string(),
                _ => return Err("`value` needs the text to enter.".into()),
            };
            if value.chars().count() > MAX_TEXT_CHARS {
                return Err(format!(
                    "`value` is longer than {MAX_TEXT_CHARS} characters."
                ));
            }
            call(BrowserCall::Fill {
                element: required_ref(args, "ref")?,
                value,
            })
        },
    },
    Tool {
        name: "browser_press_key",
        description: "Press a key or a shortcut in a page, such as \"enter\", \"tab\" or \
\"ctrl+a\". Keys: letters, digits, enter, tab, escape, backspace, delete, space, up, down, left, \
right, home, end, pageup, pagedown, f1-f12; modifiers: ctrl, shift, alt, meta.",
        schema: || {
            schema(
                &["keys"],
                json!({
                    "keys": { "type": "string", "description": "Such as \"ctrl+shift+k\"." },
                    "ref": ref_schema("Focus this element first; else the key goes to what has focus."),
                    "page": page_schema(),
                }),
            )
        },
        parse: |args| {
            let keys = text_arg(args, "keys", MAX_KEYS_CHARS)?.ok_or("`keys` is required.")?;
            call(BrowserCall::PressKey {
                page: page_arg(args)?,
                element: ref_arg(args, "ref")?,
                combo: parse_combo(&keys)?,
            })
        },
    },
    Tool {
        name: "browser_evaluate",
        description: "Run a JavaScript function in a page and get what it returns as JSON. \
Promises are awaited.",
        schema: || {
            schema(
                &["function"],
                json!({
                    "function": {
                        "type": "string",
                        "description": "Such as \"() => document.title\" or \
                \"async (el) => el.innerText\".",
                    },
                    "refs": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Elements to pass to the function, as refs from \
                browser_snapshot.",
                    },
                    "page": page_schema(),
                }),
            )
        },
        parse: |args| {
            let elements = match args.get("refs") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(refs)) => refs
                    .iter()
                    .map(|r| parse_ref(r, "refs"))
                    .collect::<Result<_, _>>()?,
                Some(_) => return Err("`refs` must be a list, such as [\"e12\"].".into()),
            };
            call(BrowserCall::Evaluate {
                page: page_arg(args)?,
                function: text_arg(args, "function", MAX_FUNCTION_CHARS)?
                    .ok_or("`function` is required.")?,
                elements,
            })
        },
    },
    Tool {
        name: "browser_wait_for",
        description: "Wait until a page shows some text.",
        schema: || {
            schema(
                &["text"],
                json!({
                    "text": { "type": "string" },
                    "timeout_seconds": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_WAIT_SECS,
                        "description": format!("{DEFAULT_WAIT_SECS} when left out."),
                    },
                    "page": page_schema(),
                }),
            )
        },
        parse: |args| {
            let secs = match args.get("timeout_seconds") {
                None | Some(Value::Null) => DEFAULT_WAIT_SECS,
                Some(v) => v
                    .as_u64()
                    .filter(|secs| (1..=MAX_WAIT_SECS).contains(secs))
                    .ok_or_else(|| format!("`timeout_seconds` must be 1 to {MAX_WAIT_SECS}."))?,
            };
            call(BrowserCall::WaitFor {
                page: page_arg(args)?,
                text: text_arg(args, "text", MAX_WAIT_CHARS)?.ok_or("`text` is required.")?,
                timeout: Duration::from_secs(secs),
            })
        },
    },
    Tool {
        name: "browser_console",
        description: "Read a page's console messages and uncaught errors since it last navigated.",
        schema: || {
            schema(
                &[],
                json!({
                    "errors_only": { "type": "boolean", "description": "Leave out all but errors." },
                    "page": page_schema(),
                }),
            )
        },
        parse: |args| {
            call(BrowserCall::Console {
                page: page_arg(args)?,
                errors_only: flag(args, "errors_only")?,
            })
        },
    },
    Tool {
        name: "browser_network",
        description: "List a page's network requests since it last navigated, or read one \
request's headers and bodies.",
        schema: || {
            schema(
                &[],
                json!({
                    "request": {
                        "type": "integer",
                        "description": "The number of a listed request, to read it.",
                    },
                    "page": page_schema(),
                }),
            )
        },
        parse: |args| {
            let request = match args.get("request") {
                None | Some(Value::Null) => None,
                Some(v) => Some(
                    v.as_u64()
                        .ok_or("`request` must be a listed request's number.")?,
                ),
            };
            call(BrowserCall::Network {
                page: page_arg(args)?,
                request,
            })
        },
    },
    Tool {
        name: "browser_emulate",
        description: "Change how a page is shown, such as a phone's viewport or dark mode. It \
lasts until you change it back.",
        schema: || {
            schema(
                &[],
                json!({
                    "width": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_VIEWPORT,
                        "description": "The viewport's width in CSS pixels; needs height too.",
                    },
                    "height": { "type": "integer", "minimum": 1, "maximum": MAX_VIEWPORT },
                    "mobile": {
                        "type": "boolean",
                        "description": "With width and height: act as a phone with a touch screen.",
                    },
                    "reset_viewport": {
                        "type": "boolean",
                        "description": "Go back to the canvas tab's size.",
                    },
                    "color_scheme": { "type": "string", "enum": ["auto", "light", "dark"] },
                    "page": page_schema(),
                }),
            )
        },
        parse: parse_emulate,
    },
    Tool {
        name: "browser_dialog",
        description: "Answer the alert, confirm or prompt a page shows. The page is stuck until \
you do.",
        schema: || {
            schema(
                &["accept"],
                json!({
                    "accept": { "type": "boolean", "description": "OK (true) or Cancel (false)." },
                    "text": { "type": "string", "description": "What to enter in a prompt." },
                    "page": page_schema(),
                }),
            )
        },
        parse: |args| {
            let accept = args
                .get("accept")
                .and_then(Value::as_bool)
                .ok_or("`accept` must be true or false.")?;
            let text = match args.get("text") {
                None | Some(Value::Null) => None,
                Some(Value::String(text)) => Some(text.clone()),
                Some(_) => return Err("`text` must be text.".into()),
            };
            call(BrowserCall::Dialog {
                page: page_arg(args)?,
                accept,
                text,
            })
        },
    },
];

/// What the server's instructions say about the browser tools that are on.
pub fn instructions(tools: &[&str]) -> Option<String> {
    tools.contains(&"browser_open").then(|| {
        let read = if tools.contains(&"browser_snapshot") {
            " Read a page with browser_snapshot, whose refs the other browser tools take."
        } else {
            ""
        };
        format!(
            "Your browser_* tools drive Girard's built-in browser: pages you open with \
browser_open appear in the canvas next to the conversation, where the user can see and use them. \
You only see pages you opened.{read} Servers you start listen on this computer's localhost, even \
inside a sandbox, so open them at http://localhost:<port>."
        )
    })
}

fn schema(required: &[&str], properties: Value) -> Value {
    json!({ "type": "object", "properties": properties, "required": required })
}

fn url_schema() -> Value {
    json!({ "type": "string", "description": "Such as http://localhost:3000." })
}

fn page_schema() -> Value {
    json!({
        "type": "integer",
        "description": "The page's id; the page you used last when left out.",
    })
}

fn ref_schema(what: &str) -> Value {
    json!({
        "type": "string",
        "description": format!("{what} A ref from browser_snapshot, such as \"e12\"."),
    })
}

fn page_arg(args: &Value) -> Result<Option<u32>, String> {
    match args.get("page") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .and_then(|id| u32::try_from(id).ok())
            .map(Some)
            .ok_or_else(|| "`page` must be a page id, as browser_pages lists them.".into()),
    }
}

/// The optional flag `key`, off when left out.
fn flag(args: &Value, key: &str) -> Result<bool, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(on)) => Ok(*on),
        Some(_) => Err(format!("`{key}` must be true or false.")),
    }
}

/// The number in a ref such as `"e12"`.
fn parse_ref(value: &Value, key: &str) -> Result<u64, String> {
    value
        .as_str()
        .and_then(|text| text.trim().strip_prefix('e'))
        .and_then(|n| n.parse().ok())
        .ok_or_else(|| format!("`{key}` needs a ref from browser_snapshot, such as \"e12\"."))
}

fn ref_arg(args: &Value, key: &str) -> Result<Option<u64>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => parse_ref(value, key).map(Some),
    }
}

fn required_ref(args: &Value, key: &str) -> Result<u64, String> {
    parse_ref(args.get(key).unwrap_or(&Value::Null), key)
}

fn parse_navigate(args: &Value) -> Result<ToolCall, String> {
    let url = text_arg(args, "url", MAX_URL_CHARS)?;
    let action = text_arg(args, "action", 20)?;
    let to = match (url, action.as_deref()) {
        (Some(url), None) => Destination::Url(url),
        (None, Some("back")) => Destination::Back,
        (None, Some("forward")) => Destination::Forward,
        (None, Some("reload")) => Destination::Reload {
            ignore_cache: flag(args, "ignore_cache")?,
        },
        (None, Some(_)) => return Err("`action` must be back, forward or reload.".into()),
        _ => return Err("Give either `url` or `action`.".into()),
    };
    call(BrowserCall::Navigate {
        page: page_arg(args)?,
        to,
    })
}

fn parse_emulate(args: &Value) -> Result<ToolCall, String> {
    let side = |key: &str| match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .filter(|n| (1..=MAX_VIEWPORT).contains(n))
            .map(|n| Some(n as u32))
            .ok_or_else(|| format!("`{key}` must be 1 to {MAX_VIEWPORT}.")),
    };
    let mobile = flag(args, "mobile")?;
    let viewport = match (
        flag(args, "reset_viewport")?,
        side("width")?,
        side("height")?,
    ) {
        (true, None, None) => Some(Viewport::Reset),
        (true, ..) => return Err("Give either `reset_viewport` or a size.".into()),
        (false, Some(width), Some(height)) => Some(Viewport::Size {
            width,
            height,
            mobile,
        }),
        (false, None, None) if !mobile => None,
        _ => return Err("`width` and `height` go together.".into()),
    };
    let color_scheme = match text_arg(args, "color_scheme", 20)?.as_deref() {
        None => None,
        Some("auto") => Some(ColorScheme::Auto),
        Some("light") => Some(ColorScheme::Light),
        Some("dark") => Some(ColorScheme::Dark),
        Some(_) => return Err("`color_scheme` must be auto, light or dark.".into()),
    };
    if viewport.is_none() && color_scheme.is_none() {
        return Err("Say what to change: a viewport size or `color_scheme`.".into());
    }
    call(BrowserCall::Emulate {
        page: page_arg(args)?,
        viewport,
        color_scheme,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(name: &str, args: Value) -> Result<BrowserCall, String> {
        let tool = TOOLS.iter().find(|t| t.name == name).unwrap();
        match (tool.parse)(&args)? {
            ToolCall::Browser(call) => Ok(call),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn every_required_argument_is_described_and_checked() {
        for tool in TOOLS {
            let schema = (tool.schema)();
            for key in schema["required"].as_array().into_iter().flatten() {
                let key = key.as_str().unwrap();
                assert!(schema["properties"][key].is_object(), "{}", tool.name);
                assert!((tool.parse)(&json!({})).is_err(), "{}", tool.name);
            }
        }
    }

    #[test]
    fn navigates_to_one_place() {
        assert_eq!(
            parse(
                "browser_navigate",
                json!({ "url": " http://x ", "page": 2 })
            ),
            Ok(BrowserCall::Navigate {
                page: Some(2),
                to: Destination::Url("http://x".into()),
            })
        );
        assert_eq!(
            parse(
                "browser_navigate",
                json!({ "action": "reload", "ignore_cache": true })
            ),
            Ok(BrowserCall::Navigate {
                page: None,
                to: Destination::Reload { ignore_cache: true },
            })
        );
        for args in [
            json!({}),
            json!({ "url": "http://x", "action": "back" }),
            json!({ "action": "up" }),
            json!({ "url": "http://x", "page": "first" }),
        ] {
            assert!(parse("browser_navigate", args.clone()).is_err(), "{args}");
        }
    }

    #[test]
    fn refs_come_from_snapshots() {
        assert_eq!(
            parse("browser_click", json!({ "ref": "e12" })),
            Ok(BrowserCall::Click {
                element: 12,
                double: false,
            })
        );
        for bad in [json!("12"), json!("button"), json!(12), json!("e")] {
            assert!(
                parse("browser_click", json!({ "ref": bad })).is_err(),
                "{bad}"
            );
        }
        assert_eq!(
            parse(
                "browser_evaluate",
                json!({ "function": "(a) => a.id", "refs": ["e1", "e2"] })
            ),
            Ok(BrowserCall::Evaluate {
                page: None,
                function: "(a) => a.id".into(),
                elements: vec![1, 2],
            })
        );
    }

    #[test]
    fn fills_keep_their_text_and_take_flags() {
        let fill = |value: Value| {
            parse("browser_fill", json!({ "ref": "e1", "value": value })).map(|call| match call {
                BrowserCall::Fill { value, .. } => value,
                other => panic!("{other:?}"),
            })
        };
        assert_eq!(fill(json!(" a ")), Ok(" a ".into()));
        assert_eq!(fill(json!("")), Ok(String::new()));
        assert_eq!(fill(json!(true)), Ok("true".into()));
        assert!(fill(json!(null)).is_err());
    }

    #[test]
    fn emulation_needs_something_to_change() {
        let size = json!({ "width": 390, "height": 844, "mobile": true });
        assert_eq!(
            parse("browser_emulate", size),
            Ok(BrowserCall::Emulate {
                page: None,
                viewport: Some(Viewport::Size {
                    width: 390,
                    height: 844,
                    mobile: true,
                }),
                color_scheme: None,
            })
        );
        for args in [
            json!({}),
            json!({ "width": 390 }),
            json!({ "mobile": true }),
            json!({ "width": 0, "height": 1 }),
            json!({ "reset_viewport": true, "width": 1, "height": 1 }),
            json!({ "color_scheme": "sepia" }),
        ] {
            assert!(parse("browser_emulate", args.clone()).is_err(), "{args}");
        }
    }

    #[test]
    fn waits_are_bounded() {
        let wait = |args: Value| match parse("browser_wait_for", args)? {
            BrowserCall::WaitFor { timeout, .. } => Ok::<u64, String>(timeout.as_secs()),
            other => panic!("{other:?}"),
        };
        assert_eq!(wait(json!({ "text": "Done" })), Ok(DEFAULT_WAIT_SECS));
        assert!(wait(json!({ "text": "Done", "timeout_seconds": 0 })).is_err());
        assert!(wait(json!({ "text": "Done", "timeout_seconds": 9999 })).is_err());
    }

    #[test]
    fn instructions_follow_the_tools_that_are_on() {
        assert_eq!(instructions(&[]), None);
        assert!(
            !instructions(&["browser_open"])
                .unwrap()
                .contains("browser_snapshot")
        );
        assert!(
            instructions(&["browser_open", "browser_snapshot"])
                .unwrap()
                .contains("browser_snapshot")
        );
    }
}
