//! Connects agents' browser tools to the canvas browser, making sure each
//! session has a page to work on, and opens the pages agents ask for.

use std::sync::Arc;

use futures::StreamExt as _;

use super::*;
use crate::canvas::CanvasTool;
use crate::canvas::browser::host::{BrowserHost, OpenPage};
use crate::canvas::browser::{Owner, hub};
use crate::local_server::{BROWSER_GROUP, BrowserConnect, LocalServer};

impl Workspace {
    /// Answers `server`'s requests for the canvas browser.
    pub(super) fn serve_browser_connections(server: &LocalServer, cx: &mut Context<Self>) {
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

    /// The browser, once `caller` has a page in it: its saved tabs
    /// reopened, else a new blank one.
    fn browser_connect(
        &mut self,
        caller: &str,
        cx: &mut Context<Self>,
    ) -> Task<Result<Arc<BrowserHost>, String>> {
        if !crate::girard_tools::enabled(BROWSER_GROUP, cx) {
            return Task::ready(Err(
                "The Browser tools are turned off in Girard settings.".into()
            ));
        }
        let Some(record) = self
            .session_by_id(caller, cx)
            .map(|s| s.read(cx).record.clone())
        else {
            return Task::ready(Err("Your session is no longer open in Girard.".into()));
        };
        let scope = canvas_panel::session_canvas_scope(&record);
        let session = record.id.clone();
        let hub = hub::hub(cx);
        let mut pages = hub.read(cx).pages_of(&scope, &session);
        if pages.is_empty() {
            pages = self.reopen_agent_tabs(&scope, &session, cx);
        }
        if pages.is_empty() {
            let page = self.open_page(&scope, "about:blank", Owner::Session(session.clone()), cx);
            self.add_browser_tab(scope, page.clone(), "about:blank".into(), Some(session), cx);
            pages.push(page);
        }
        // The agent sees a page once its owner is known.
        let ready: Vec<_> = pages
            .iter()
            .map(|page| hub.update(cx, |hub, cx| hub.ready(page, cx)))
            .collect();
        let host = hub.update(cx, |hub, cx| hub.host(cx));
        cx.spawn(async move |_, _| {
            let result = async {
                for ready in ready {
                    ready.await?;
                }
                host.await
            }
            .await;
            // Agents can't press the button themselves; they can ask.
            result.map_err(|err| match gpui_web::engine_error() {
                Some(_) => format!(
                    "{err} Ask the user to press Try again in Girard's browser tab, or to \
                     restart Girard."
                ),
                None => err,
            })
        })
    }

    /// Opens pages for `session`'s saved tabs in `scope` that have none
    /// (after a restart).
    fn reopen_agent_tabs(
        &mut self,
        scope: &str,
        session: &str,
        cx: &mut Context<Self>,
    ) -> Vec<Entity<gpui_web::WebView>> {
        let missing: Vec<(String, String)> = self
            .settings
            .ui
            .canvas_tabs
            .get(scope)
            .into_iter()
            .flat_map(|t| &t.tabs)
            .filter(|tab| tab.tool == CanvasTool::Browser && tab.owner.as_deref() == Some(session))
            .filter(|tab| {
                !self.canvas.browsers.contains_key(&tab.id)
                    && !self.canvas.browser_targets.contains_key(&tab.id)
            })
            .map(|tab| {
                (
                    tab.id.clone(),
                    tab.url.clone().unwrap_or_else(|| "about:blank".into()),
                )
            })
            .collect();
        missing
            .into_iter()
            .map(|(id, url)| {
                let page = self.open_page(scope, &url, Owner::Session(session.to_string()), cx);
                self.canvas
                    .browser_targets
                    .insert(id, (scope.to_string(), page.clone()));
                page
            })
            .collect()
    }

    /// An agent's `Target.createTarget`: a new tab of its session's scope.
    pub(super) fn agent_open_page(&mut self, request: OpenPage, cx: &mut Context<Self>) {
        let OpenPage {
            session,
            url,
            reply,
        } = request;
        let Some(record) = self
            .session_by_id(&session, cx)
            .map(|s| s.read(cx).record.clone())
        else {
            reply
                .send(Err("Your session is no longer open in Girard.".into()))
                .ok();
            return;
        };
        let scope = canvas_panel::session_canvas_scope(&record);
        let page = self.open_page(&scope, &url, Owner::Session(session.clone()), cx);
        self.add_browser_tab(scope, page.clone(), url, Some(session), cx);
        let ready = hub::hub(cx).update(cx, |hub, cx| hub.ready(&page, cx));
        cx.background_spawn(async move {
            reply.send(ready.await).ok();
        })
        .detach();
    }
}
