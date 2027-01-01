//! What the agents' browser tools do: one [`AgentBrowser`] per agent session
//! drives that session's pages over the DevTools protocol, through
//! [`super::proxy`], which shows it no others.
//!
//! [`state`] keeps what the browser reports about the pages, [`snapshot`]
//! turns a page into text, and [`actions`] carries the calls out.

use agent_core::Locked as _;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::StreamExt as _;
use serde_json::{Value, json};
use tokio::sync::watch;

use super::cdp::Cdp;
use super::host::BrowserHost;
use super::url_for_input;
use state::State;

mod actions;
pub use actions::NO_PAGES;
mod snapshot;
mod state;
#[cfg(test)]
mod tests;

/// How long the browser may take to answer one command.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a new page may take to be there to drive.
const ATTACH_TIMEOUT: Duration = Duration::from_secs(10);

/// An agent session's connection to its pages.
pub struct AgentBrowser {
    cdp: Cdp,
    state: Mutex<State>,
    /// Bumped with every change to `state`.
    changed: watch::Sender<u64>,
}

impl AgentBrowser {
    /// Connects `session` to its pages in `host`. Runs on the tokio runtime.
    pub fn connect(host: Arc<BrowserHost>, session: String) -> Arc<Self> {
        let (cdp, commands, answers) = Cdp::in_process();
        tokio::spawn(super::proxy::run(host, session, commands, answers));
        Self::drive(cdp)
    }

    /// Drives the pages `cdp` shows.
    fn drive(cdp: Cdp) -> Arc<Self> {
        let mut events = cdp.subscribe();
        let this = Arc::new(Self {
            cdp,
            state: Mutex::default(),
            changed: watch::Sender::new(0),
        });
        // Weak, so the connection ends with its last user.
        let weak = Arc::downgrade(&this);
        tokio::spawn(async move {
            while let Some(event) = events.next().await {
                let Some(this) = weak.upgrade() else { return };
                {
                    // Sent before anyone sees the new state, so a page is set
                    // up before the first command for it.
                    let mut state = this.state.locked();
                    for command in state.apply(&event) {
                        this.cdp
                            .send(command.method, command.params, command.session.as_deref());
                    }
                }
                this.changed.send_modify(|n| *n += 1);
            }
        });
        this.cdp.send(
            "Target.setDiscoverTargets",
            json!({ "discover": true }),
            None,
        );
        this.cdp.send(
            "Target.setAutoAttach",
            json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true }),
            None,
        );
        this
    }

    /// The browser went away; connect again.
    pub fn is_closed(&self) -> bool {
        self.cdp.is_closed()
    }

    /// Sends a command to `session`, or the browser, and waits for its result.
    async fn command(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        let answer = self.cdp.call(method, params, session);
        match tokio::time::timeout(COMMAND_TIMEOUT, answer).await {
            Ok(Ok(result)) => Ok(result),
            Ok(Err(err)) if err.message.contains("Session with given id not found") => {
                Err("The page closed.".into())
            }
            Ok(Err(err)) => Err(err.message),
            Err(_) => Err(format!(
                "The page didn't answer within {} seconds; it may be busy. Reload it, or close \
it and open it again.",
                COMMAND_TIMEOUT.as_secs()
            )),
        }
    }

    /// Waits until `done` holds of the state, for up to `limit`; whether it did.
    async fn wait_until(&self, limit: Duration, done: impl Fn(&State) -> bool) -> bool {
        let mut changed = self.changed.subscribe();
        let wait = async {
            loop {
                if done(&self.state.locked()) {
                    return;
                }
                // The sender is `self`'s.
                changed.changed().await.ok();
            }
        };
        tokio::select! {
            () = wait => true,
            () = tokio::time::sleep(limit) => false,
            () = self.cdp.closed() => false,
        }
    }

    /// Waits until the pages with these DevTools targets can be driven.
    pub async fn attached(&self, targets: &[String]) {
        let all = |state: &State| {
            targets
                .iter()
                .all(|target| state.pages.iter().any(|page| page.target == *target))
        };
        if !self.wait_until(ATTACH_TIMEOUT, all).await {
            tracing::warn!("browser tools: not every page could be attached to in time");
        }
    }
}

/// The URL an agent's `input` names, if it may open it. The browser runs
/// outside the sandbox of a `sandboxed` agent, so that gets no URLs that
/// would show it this computer's files.
pub fn destination(input: &str, sandboxed: bool) -> Result<String, String> {
    const KNOWN: [&str; 9] = [
        "http",
        "https",
        "about",
        "data",
        "blob",
        "file",
        "chrome",
        "view-source",
        "devtools",
    ];
    let parse = |text: &str| {
        reqwest::Url::parse(text)
            .ok()
            .filter(|url| KNOWN.contains(&url.scheme()))
    };
    // "localhost:3000" and "example.com" come without a scheme.
    let url = parse(input)
        .or_else(|| {
            url_for_input(input)
                .filter(|url| *url != super::search_url(input))
                .and_then(|url| parse(&url))
        })
        .ok_or_else(|| format!("\"{input}\" isn't a URL the browser can open."))?;
    let inside = match url.scheme() {
        "http" | "https" | "data" | "blob" => true,
        "about" => url.as_str() == "about:blank",
        _ => false,
    };
    if sandboxed && !inside {
        return Err(format!(
            "You run in a sandbox and the browser doesn't, so it opens no {}: URLs for you. To \
show files, serve their folder (such as with `python3 -m http.server`) and open \
http://localhost:<port>.",
            url.scheme()
        ));
    }
    Ok(url.into())
}
