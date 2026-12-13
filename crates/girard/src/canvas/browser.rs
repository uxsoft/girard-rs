//! The canvas's Browser tool: Chromium embedded through [`gpui_web`], one
//! profile per canvas scope, shown by [`view::BrowserView`] and shared with
//! agents through [`proxy`] over the Chrome DevTools Protocol. Each tab can
//! dock the page's own DevTools under it.
//!
//! [`hub`] owns the pages; [`cdp`], [`host`] and [`proxy`] are the DevTools
//! side and stay free of GPUI.

use std::collections::HashMap;
use std::path::PathBuf;

use gpui_kit::{App, NoAction};

pub mod cdp;
pub mod devtools;
pub mod host;
pub mod hub;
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
        BrowserForward,
        BrowserToggleDevTools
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
pub const DEVTOOLS_KEYS: &[&str] = if cfg!(target_os = "macos") {
    &["f12", "cmd-alt-i"]
} else {
    &["f12", "ctrl-shift-i"]
};
pub const COPY_KEY: &str = "secondary-c";
pub const CUT_KEY: &str = "secondary-x";
pub const PASTE_KEY: &str = "secondary-v";

/// Binds the browser tab's keys.
pub fn init(cx: &mut App) {
    let mut bindings = vec![
        crate::key_binding(cx, FOCUS_URL_KEY, BrowserFocusUrl, Some(CONTEXT)),
        crate::key_binding(cx, COPY_KEY, BrowserCopy, Some(PAGE_CONTEXT)),
        crate::key_binding(cx, CUT_KEY, BrowserCut, Some(PAGE_CONTEXT)),
        crate::key_binding(cx, PASTE_KEY, BrowserPaste, Some(PAGE_CONTEXT)),
        // The page moves focus within itself; the window's Tab would leave it.
        crate::key_binding(cx, "tab", NoAction, Some(PAGE_CONTEXT)),
        crate::key_binding(cx, "shift-tab", NoAction, Some(PAGE_CONTEXT)),
        // Web apps submit with it; the page keeps it from moving the ticket.
        crate::key_binding(cx, crate::MOVE_TICKET_KEY, NoAction, Some(PAGE_CONTEXT)),
        // Browsers reload without the cache with it.
        crate::key_binding(cx, crate::CODE_REVIEW_KEY, NoAction, Some(PAGE_CONTEXT)),
    ];
    bindings.extend(
        RELOAD_KEYS
            .iter()
            .map(|key| crate::key_binding(cx, key, BrowserReload, Some(CONTEXT))),
    );
    bindings.extend(
        BACK_KEYS
            .iter()
            .map(|key| crate::key_binding(cx, key, BrowserBack, Some(PAGE_CONTEXT))),
    );
    bindings.extend(
        FORWARD_KEYS
            .iter()
            .map(|key| crate::key_binding(cx, key, BrowserForward, Some(PAGE_CONTEXT))),
    );
    bindings.extend(
        DEVTOOLS_KEYS
            .iter()
            .map(|key| crate::key_binding(cx, key, BrowserToggleDevTools, Some(CONTEXT))),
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
}

impl Owners {
    pub fn get(&self, target: &str) -> Option<&Owner> {
        self.targets.get(target)
    }

    pub fn set(&mut self, target: impl Into<String>, owner: Owner) {
        self.targets.insert(target.into(), owner);
    }

    pub fn remove(&mut self, target: &str) {
        self.targets.remove(target);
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
}

/// Where a scope's pages keep their profile: cookies, storage and sign-ins.
/// Its folder name keeps letters, digits and `-`, writes `:` as `_` (as
/// older versions did, so `session:<id>` keeps its folder) and every other
/// byte as `%XX`, so no two scopes share a folder.
pub fn profile_dir(scope: &str) -> PathBuf {
    let mut name = String::with_capacity(scope.len());
    for byte in scope.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' => name.push(byte as char),
            b':' => name.push('_'),
            _ => name.push_str(&format!("%{byte:02X}")),
        }
    }
    // Chromium keeps profiles directly in its own directory.
    cef_dir().join(format!("scope-{name}"))
}

/// Chromium's own files: its state and every scope's profile.
pub fn cef_dir() -> PathBuf {
    browser_dir().join("cef")
}

/// The built girard binary, which tests run Chromium's subprocesses from
/// (`cargo build -p girard`, with `--release` for release tests), if there
/// is one. The test's own profile comes first.
#[cfg(test)]
pub fn test_subprocess_binary() -> Option<PathBuf> {
    let target = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let profiles = if cfg!(debug_assertions) {
        ["debug", "release"]
    } else {
        ["release", "debug"]
    };
    profiles
        .map(|profile| target.join(profile).join("girard"))
        .into_iter()
        .find(|path| path.exists())
}

/// How agents' browser tools reach the browser: on Unix a pipe, on fds 3
/// and 4 that `main` reserves first thing; elsewhere a local port.
pub fn remote_debugging() -> gpui_web::RemoteDebugging {
    if cfg!(unix) {
        gpui_web::RemoteDebugging::Pipe
    } else {
        gpui_web::RemoteDebugging::Port
    }
}

/// Starts the browser engine as the app does, for a test, with its
/// subprocesses run from `girard`. A test can't reserve the pipe's fds, so
/// its pipe falls back to a port, as the app's would.
#[cfg(test)]
pub fn init_test_runtime(girard: PathBuf, cx: &mut App) {
    gpui_web::init(
        gpui_web::RuntimeOptions {
            root_cache_dir: cef_dir(),
            download_dir: None,
            remote_debugging: remote_debugging(),
            log_level: gpui_web::LogLevel::Warning,
            log_file: None,
            user_agent_product: None,
            system_dns: true,
            allow_local_network: true,
            subprocess_path: Some(girard),
        },
        cx,
    );
}

/// Node.js's `npx`, which runs the agents' browser tools.
pub fn npx() -> Option<PathBuf> {
    agent_core::find_tool("npx", "GIRARD_NPX_PATH")
}

/// Girard's browser files.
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
    Some(search_url(input))
}

/// The search for `query`.
pub fn search_url(query: &str) -> String {
    format!("https://duckduckgo.com/?q={}", percent_encode(query.trim()))
}

/// `url` as handed to the system's default browser, if it can be: only web
/// pages, not data:, about:, devtools: or file: ones.
pub fn external_url(url: &str) -> Option<&str> {
    let url = url.trim();
    let lower = url.to_ascii_lowercase();
    ["http://", "https://"]
        .iter()
        .any(|scheme| lower.starts_with(scheme))
        .then_some(url)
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
    fn only_web_pages_open_externally() {
        assert_eq!(
            external_url("https://example.com/a"),
            Some("https://example.com/a")
        );
        assert_eq!(
            external_url("HTTP://localhost:3000"),
            Some("HTTP://localhost:3000")
        );
        assert_eq!(
            external_url("  https://example.com \n"),
            Some("https://example.com")
        );
        assert_eq!(external_url("about:blank"), None);
        assert_eq!(external_url("data:text/html,<p>hi</p>"), None);
        assert_eq!(
            external_url("devtools://devtools/bundled/inspector.html"),
            None
        );
        assert_eq!(external_url("file:///tmp/x"), None);
        assert_eq!(external_url(""), None);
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
    }

    #[::core::prelude::v1::test]
    fn profiles_are_named_after_their_scope() {
        let dir = profile_dir("session:abc/../x");
        assert_eq!(dir.file_name().unwrap(), "scope-session_abc%2F%2E%2E%2Fx");
        // Older versions' folders stay.
        let id = "0f6c1d2e-3b4a-4c5d-8e9f-a0b1c2d3e4f5";
        assert_eq!(
            profile_dir(&format!("session:{id}")).file_name().unwrap(),
            format!("scope-session_{id}").as_str()
        );
        assert_eq!(
            profile_dir(id).file_name().unwrap(),
            format!("scope-{id}").as_str()
        );
        assert_ne!(profile_dir("a:b"), profile_dir("a_b"));
        assert_ne!(profile_dir("a_b"), profile_dir("a%5Fb"));
    }
}
