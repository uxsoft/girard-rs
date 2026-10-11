//! Connects agents' browser tools to the canvas browser of their session's
//! scope, making sure they have a page to work on.

use std::sync::Arc;

use futures::StreamExt as _;

use super::*;
use crate::canvas::CanvasTool;
use crate::canvas::browser::{Owner, host::BrowserHost, hub};
use crate::peers::{BROWSER_GROUP, BrowserConnect, PeerServer};

impl Workspace {
    /// Answers `server`'s requests for the canvas browser.
    pub(super) fn serve_browser_connections(server: &PeerServer, cx: &mut Context<Self>) {
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<BrowserConnect>();
        server.set_browser(tx);
        cx.spawn(async move |this, cx| {
            while let Some(BrowserConnect { caller, reply }) = rx.next().await {
                let Ok(task) = this.update(cx, |this, cx| this.browser_connect(&caller, cx)) else {
                    return;
                };
                cx.background_spawn(async move {
                    reply.send(task.await).ok();
                })
                .detach();
            }
        })
        .detach();
    }

    /// The browser of `caller`'s scope, once the session has a page in it:
    /// its saved tabs reopened, else a new blank one.
    fn browser_connect(
        &mut self,
        caller: &str,
        cx: &mut Context<Self>,
    ) -> Task<Result<Arc<BrowserHost>, String>> {
        if !crate::wisp_tools::enabled(BROWSER_GROUP, cx) {
            return Task::ready(Err(
                "The Browser tools are turned off in Wisp settings.".into()
            ));
        }
        let Some(record) = self
            .sessions
            .iter()
            .find(|s| s.read(cx).id() == caller)
            .map(|s| s.read(cx).record.clone())
        else {
            return Task::ready(Err("Your session is no longer open in Wisp.".into()));
        };
        let scope = canvas_panel::session_canvas_scope(&record);
        let session = record.id.clone();
        let host = hub::hub(cx).update(cx, |hub, cx| hub.ensure(&scope, cx));
        cx.spawn(async move |this, cx| {
            let host = host.await?;
            let missing = this
                .update(cx, |this, cx| {
                    this.unopened_agent_tabs(&scope, &session, &host, cx)
                })
                .map_err(|_| "Wisp is closing.".to_string())?;
            let Some(missing) = missing else {
                return Ok(host);
            };
            if missing.is_empty() {
                let target = host
                    .create_target("about:blank", Owner::Session(session.clone()))
                    .await
                    .map_err(|e| format!("{e:#}"))?;
                this.update(cx, |this, cx| {
                    this.add_browser_tab(
                        scope.clone(),
                        target,
                        "about:blank".into(),
                        Some(session.clone()),
                        cx,
                    )
                })
                .ok();
            }
            for (id, url) in missing {
                let target = host
                    .create_target(&url, Owner::Session(session.clone()))
                    .await
                    .map_err(|e| format!("{e:#}"))?;
                this.update(cx, |this, _| {
                    this.browser_targets.insert(id, (scope.clone(), target));
                })
                .ok();
            }
            Ok(host)
        })
    }

    /// `None` when `session` already has a page in `scope`'s browser, else
    /// the saved tabs it opened that have no page yet (tab id and URL).
    fn unopened_agent_tabs(
        &mut self,
        scope: &str,
        session: &str,
        host: &BrowserHost,
        cx: &App,
    ) -> Option<Vec<(String, String)>> {
        let owned = host.owners().of_session(session);
        let tabs = self.settings.canvas_tabs.get(scope);
        let mut missing = Vec::new();
        for tab in tabs.into_iter().flat_map(|t| &t.tabs) {
            if tab.tool != CanvasTool::Browser || tab.owner.as_deref() != Some(session) {
                continue;
            }
            let target = match self.browsers.get(&tab.id) {
                // A view still opening its page counts as having one.
                Some(browser) if browser.view.read(cx).is_opening() => return None,
                Some(browser) => browser.view.read(cx).target().map(str::to_string),
                None => self
                    .browser_targets
                    .get(&tab.id)
                    .map(|(_, target)| target.clone()),
            };
            match target {
                Some(target) if owned.contains(&target) => return None,
                _ => missing.push((
                    tab.id.clone(),
                    tab.url.clone().unwrap_or_else(|| "about:blank".into()),
                )),
            }
        }
        // Views of pages that are gone make way for the reopened pages.
        for (id, _) in &missing {
            self.browsers.remove(id);
        }
        Some(missing)
    }
}
