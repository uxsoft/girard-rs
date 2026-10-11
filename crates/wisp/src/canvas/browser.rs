//! The canvas's Browser tool: a headless Chromium-family browser per canvas
//! scope, drawn by [`view::BrowserView`] from the frames it streams over the
//! Chrome DevTools Protocol, and shared with agents through [`proxy`].
//!
//! The engine half ([`cdp`], [`host`], [`proxy`], [`locate`], [`download`])
//! stays free of GPUI; [`hub`] and [`view`] put it on screen.

use std::collections::HashMap;
use std::path::PathBuf;

use gpui_kit::{App, KeyBinding, NoAction};

pub mod cdp;
pub mod download;
pub mod host;
pub mod hub;
pub mod keys;
pub mod locate;
pub mod proxy;
pub mod view;

gpui_kit::actions!(
    browser,
    [
        BrowserCopy,
        BrowserCut,
        BrowserPaste,
        BrowserFocusUrl,
        BrowserReload,
        BrowserBack,
        BrowserForward
    ]
);

/// The key context of a browser tab, URL bar included.
pub const CONTEXT: &str = "Browser";
/// The key context of the page itself, while it has focus.
pub const PAGE_CONTEXT: &str = "BrowserPage";

pub const FOCUS_URL_KEY: &str = "secondary-l";
pub const RELOAD_KEYS: [&str; 2] = ["secondary-r", "f5"];
pub const BACK_KEYS: &[&str] = if cfg!(target_os = "macos") {
    &["alt-left", "cmd-["]
} else {
    &["alt-left"]
};
pub const FORWARD_KEYS: &[&str] = if cfg!(target_os = "macos") {
    &["alt-right", "cmd-]"]
} else {
    &["alt-right"]
};
pub const COPY_KEY: &str = "secondary-c";
pub const CUT_KEY: &str = "secondary-x";
pub const PASTE_KEY: &str = "secondary-v";

/// Binds the browser tab's keys.
pub fn init(cx: &mut App) {
    let mut bindings = vec![
        KeyBinding::new(FOCUS_URL_KEY, BrowserFocusUrl, Some(CONTEXT)),
        KeyBinding::new(COPY_KEY, BrowserCopy, Some(PAGE_CONTEXT)),
        KeyBinding::new(CUT_KEY, BrowserCut, Some(PAGE_CONTEXT)),
        KeyBinding::new(PASTE_KEY, BrowserPaste, Some(PAGE_CONTEXT)),
        // The page moves focus within itself; the window's Tab would leave it.
        KeyBinding::new("tab", NoAction, Some(PAGE_CONTEXT)),
        KeyBinding::new("shift-tab", NoAction, Some(PAGE_CONTEXT)),
    ];
    bindings.extend(
        RELOAD_KEYS
            .iter()
            .map(|key| KeyBinding::new(key, BrowserReload, Some(CONTEXT))),
    );
    bindings.extend(
        BACK_KEYS
            .iter()
            .map(|key| KeyBinding::new(key, BrowserBack, Some(PAGE_CONTEXT))),
    );
    bindings.extend(
        FORWARD_KEYS
            .iter()
            .map(|key| KeyBinding::new(key, BrowserForward, Some(PAGE_CONTEXT))),
    );
    cx.bind_keys(bindings);
}

/// Who opened a page: the user, or the agent session with this id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Owner {
    User,
    Session(String),
}

/// Who owns each page target of one browser, shared by the canvas and the
/// agents' proxy connections.
#[derive(Debug, Default)]
pub struct Owners {
    targets: HashMap<String, Owner>,
    /// Pages a canvas tab already shows, from when they were opened.
    claimed: std::collections::HashSet<String>,
}

impl Owners {
    pub fn claim(&mut self, target: impl Into<String>) {
        self.claimed.insert(target.into());
    }

    pub fn is_claimed(&self, target: &str) -> bool {
        self.claimed.contains(target)
    }

    pub fn get(&self, target: &str) -> Option<&Owner> {
        self.targets.get(target)
    }

    pub fn set(&mut self, target: impl Into<String>, owner: Owner) {
        self.targets.insert(target.into(), owner);
    }

    pub fn remove(&mut self, target: &str) {
        self.targets.remove(target);
        self.claimed.remove(target);
    }

    /// The owner of `target`, inheriting (and recording) its opener's when it
    /// has none yet: popups belong to whoever owns the page that opened them.
    pub fn resolve(&mut self, target: &str, opener: Option<&str>) -> Option<Owner> {
        if let Some(owner) = self.targets.get(target) {
            return Some(owner.clone());
        }
        let owner = self.targets.get(opener?)?.clone();
        self.targets.insert(target.to_string(), owner.clone());
        Some(owner)
    }

    /// The live targets `session` owns.
    pub fn of_session(&self, session: &str) -> Vec<String> {
        self.targets
            .iter()
            .filter(|(_, owner)| matches!(owner, Owner::Session(s) if s == session))
            .map(|(target, _)| target.clone())
            .collect()
    }
}

/// Where a scope's browser keeps its profile: cookies, storage and sign-ins.
pub fn profile_dir(scope: &str) -> PathBuf {
    let name: String = scope
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    browser_dir().join("profiles").join(name)
}

/// Node.js's `npx`, which runs the agents' browser tools.
pub fn npx() -> Option<PathBuf> {
    agent_core::find_tool("npx", "WISP_NPX_PATH")
}

/// Wisp's browser files: profiles and downloaded browsers.
pub fn browser_dir() -> PathBuf {
    crate::store::data_dir().join("browser")
}

/// What the URL bar navigates to for `input`: URLs as typed, host names with
/// a scheme added, anything else as a search.
pub fn url_for_input(input: &str) -> Option<String> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    let lower = input.to_ascii_lowercase();
    let has_scheme = [
        "http://",
        "https://",
        "file://",
        "about:",
        "data:",
        "chrome://",
    ]
    .iter()
    .any(|scheme| lower.starts_with(scheme));
    if has_scheme {
        return Some(input.to_string());
    }
    if !input.contains(char::is_whitespace) {
        let host = lower
            .split(['/', '?', '#'])
            .next()
            .unwrap_or_default()
            .rsplit_once('@')
            .map_or(lower.as_str(), |(_, host)| host)
            .split('/')
            .next()
            .unwrap_or_default()
            .to_string();
        let name = match host.rsplit_once(':') {
            Some((name, port)) if port.chars().all(|c| c.is_ascii_digit()) => name,
            _ => host.as_str(),
        };
        let local = name == "localhost"
            || name.ends_with(".localhost")
            || name
                .parse::<std::net::Ipv4Addr>()
                .is_ok_and(|ip| ip.is_loopback())
            || name == "[::1]";
        if local {
            return Some(format!("http://{input}"));
        }
        if name.contains('.') && !name.starts_with('.') && !name.ends_with('.') {
            return Some(format!("https://{input}"));
        }
    }
    Some(format!(
        "https://duckduckgo.com/?q={}",
        percent_encode(input)
    ))
}

fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// The host of `url`, for a tab without a title.
pub fn url_host(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    let host = rest.split(['/', '?', '#']).next()?;
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    (!host.is_empty()).then_some(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn urls_are_kept_and_hosts_get_a_scheme() {
        let url = |s| url_for_input(s).unwrap();
        assert_eq!(url("https://example.com/a b"), "https://example.com/a b");
        assert_eq!(url("about:blank"), "about:blank");
        assert_eq!(url("example.com"), "https://example.com");
        assert_eq!(url("docs.rs/serde?x=1"), "https://docs.rs/serde?x=1");
        assert_eq!(url("localhost:3000/app"), "http://localhost:3000/app");
        assert_eq!(url("localhost"), "http://localhost");
        assert_eq!(url("127.0.0.1:8080"), "http://127.0.0.1:8080");
        assert_eq!(url("app.localhost:5173"), "http://app.localhost:5173");
        assert_eq!(url("192.168.1.10"), "https://192.168.1.10");
        assert_eq!(url("  example.org  "), "https://example.org");
    }

    #[::core::prelude::v1::test]
    fn other_input_is_searched() {
        let url = |s| url_for_input(s).unwrap();
        assert_eq!(url("rust gpui"), "https://duckduckgo.com/?q=rust+gpui");
        assert_eq!(url("hello"), "https://duckduckgo.com/?q=hello");
        assert_eq!(url("a&b"), "https://duckduckgo.com/?q=a%26b");
        assert_eq!(
            url("what is example.com"),
            "https://duckduckgo.com/?q=what+is+example.com"
        );
        assert_eq!(url_for_input("   "), None);
    }

    #[::core::prelude::v1::test]
    fn hosts_of_urls() {
        assert_eq!(url_host("https://example.com/a?b"), Some("example.com"));
        assert_eq!(
            url_host("http://u:p@localhost:3000"),
            Some("localhost:3000")
        );
        assert_eq!(url_host("about:blank"), None);
    }

    #[::core::prelude::v1::test]
    fn popups_inherit_their_openers_owner() {
        let mut owners = Owners::default();
        owners.set("a", Owner::Session("s1".into()));
        owners.set("u", Owner::User);
        assert_eq!(
            owners.resolve("popup", Some("a")),
            Some(Owner::Session("s1".into()))
        );
        assert_eq!(owners.get("popup"), Some(&Owner::Session("s1".into())));
        assert_eq!(owners.resolve("p2", Some("u")), Some(Owner::User));
        assert_eq!(owners.resolve("p3", Some("unknown")), None);
        assert_eq!(owners.resolve("p4", None), None);
        let mut mine = owners.of_session("s1");
        mine.sort();
        assert_eq!(mine, ["a", "popup"]);
    }

    #[::core::prelude::v1::test]
    fn profiles_are_named_after_their_scope() {
        let dir = profile_dir("assistant:abc/../x");
        assert_eq!(dir.file_name().unwrap(), "assistant_abc____x");
    }
}
