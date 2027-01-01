//! Carries out agents' browser tools on the pages of their session, and
//! opens the pages they ask for.

use std::sync::Arc;

use futures::FutureExt as _;

use super::peer_mcp::PeerReply;
use super::*;
use crate::canvas::CanvasTool;
use crate::canvas::browser::agent::{NO_PAGES, destination};
use crate::canvas::browser::host::{BrowserHost, OpenPage};
use crate::canvas::browser::{Owner, hub};
use crate::local_server::{BrowserCall, mcp_content, text_block};

/// The browser, for a session's call.
struct Connected {
    host: Arc<BrowserHost>,
    /// The DevTools targets of the session's pages.
    pages: Vec<String>,
    /// The one among them that was opened for this call to use.
    spare: Option<String>,
}

impl Workspace {
    /// Answers `caller`'s browser tool call, in the browser of its canvas.
    pub(super) fn browser_call(
        &mut self,
        caller: &Entity<Session>,
        call: BrowserCall,
        cx: &mut Context<Self>,
    ) -> PeerReply {
        let sandboxed = self.is_sandboxed(caller, cx);
        let record = caller.read(cx).record.clone();
        let opens = match &call {
            // Refused before there is a tab for it.
            BrowserCall::Open { url } => match destination(url, sandboxed) {
                Ok(_) => true,
                Err(error) => return PeerReply::Now(Err(error)),
            },
            _ => false,
        };
        let Some(browser) = self.browser_connect(&record, opens, cx) else {
            return PeerReply::Now(match call {
                BrowserCall::Pages => Ok(mcp_content(vec![text_block(NO_PAGES)])),
                _ => Err(NO_PAGES.into()),
            });
        };
        let session = record.id;
        PeerReply::Later(
            async move {
                let Connected { host, pages, spare } = browser.await?;
                crate::runtime::on_tokio_cancellable(async move {
                    let agent = host.agent(&session);
                    agent.attached(&pages).await;
                    Ok(agent.run(call, spare.as_deref(), sandboxed).await)
                })
                .await
                .map_err(|e| format!("{e:#}"))?
            }
            .boxed(),
        )
    }

    /// The browser and the DevTools targets of the pages of `record`'s
    /// session, its saved tabs reopened. `None` when it has no page, unless
    /// it `opens` one: then it gets a blank one, which also starts the
    /// browser. Only the call that made that page has it as its spare, so
    /// calls made at the same time each open their own.
    fn browser_connect(
        &mut self,
        record: &store::SessionRecord,
        opens: bool,
        cx: &mut Context<Self>,
    ) -> Option<Task<Result<Connected, String>>> {
        let scope = canvas_panel::session_canvas_scope(record);
        let session = record.id.clone();
        let hub = hub::hub(cx);
        let mut pages = hub.read(cx).pages_of(&scope, &session);
        if pages.is_empty() {
            pages = self.reopen_agent_tabs(&scope, &session, cx);
        }
        let mut spare = None;
        if opens {
            spare = (self.canvas.spare_pages.remove(&session))
                .and_then(|page| page.upgrade())
                .filter(|page| pages.contains(page));
        }
        if pages.is_empty() {
            if !opens {
                return None;
            }
            let page = self.open_page(&scope, "about:blank", Owner::Session(session.clone()), cx);
            let owner = Some(session.clone());
            self.add_browser_tab(scope, page.clone(), "about:blank".into(), owner, cx);
            spare = Some(page.clone());
            pages.push(page);
        }
        // The agent sees a page once its owner is known.
        let ready: Vec<_> = pages
            .iter()
            .map(|page| hub.update(cx, |hub, cx| hub.ready(page, cx)))
            .collect();
        let host = hub.update(cx, |hub, cx| hub.host(cx));
        let spare_at = pages.iter().position(|page| Some(page) == spare.as_ref());
        let spare = spare.map(|page| page.downgrade());
        Some(cx.spawn(async move |this, cx| {
            let result = async {
                let mut pages = Vec::new();
                for ready in ready {
                    pages.push(ready.await?);
                }
                Ok(Connected {
                    host: host.await?,
                    spare: spare_at.map(|at| pages[at].clone()),
                    pages,
                })
            }
            .await;
            if let (Err(_), Some(spare)) = (&result, spare) {
                this.update(cx, |this, _| this.canvas.spare_pages.insert(session, spare))
                    .ok();
            }
            // Agents can't press the button themselves; they can ask.
            result.map_err(|err: String| match gpui_web::engine_error() {
                Some(_) => format!(
                    "{err} Ask the user to press Try again in Girard's browser tab, or to \
                     restart Girard."
                ),
                None => err,
            })
        }))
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
