//! Answers the Computer Use tools. An access request waits for the user in
//! a card in the caller's chat; actions run on the computer use worker once
//! the caller's session holds the computer.

use futures::{FutureExt as _, channel::oneshot};
use serde_json::{Value, json};

use super::peer_mcp::PeerReply;
use super::*;
use crate::{
    computer_use::{self, EndReason, card::AccessView, desktop::Preflight, policy},
    local_server::{ComputerCall, decision_timeout},
};

/// A computer use request waiting for the user's answer.
pub(super) struct PendingComputer {
    session: WeakEntity<Session>,
    /// Every app the session gets on Allow: those it has, and the new ones.
    apps: Vec<String>,
    reply: oneshot::Sender<Result<Value, String>>,
}

impl Workspace {
    pub(super) fn computer_call(
        &mut self,
        caller: &Entity<Session>,
        call: ComputerCall,
        patient: bool,
        cx: &mut Context<Self>,
    ) -> PeerReply {
        let hub = computer_use::hub(cx);
        let session_id = caller.read(cx).id().to_string();
        match call {
            ComputerCall::ListApps => {
                let kind = hub.read(cx).kind();
                PeerReply::Later(
                    async move {
                        crate::runtime::rt()
                            .spawn_blocking(move || computer_use::list_apps(kind))
                            .await
                            .map_err(|e| format!("Girard couldn't list the apps: {e}"))?
                    }
                    .boxed(),
                )
            }
            ComputerCall::RequestAccess { apps, reason } => {
                self.computer_access(caller, apps, reason, patient, cx)
            }
            ComputerCall::Stop => {
                let running = hub.read(cx).is_active_for(&session_id);
                hub.update(cx, |hub, cx| {
                    hub.end_for(&session_id, EndReason::AgentStopped, cx)
                });
                PeerReply::Now(Ok(json!({ "stopped": running })))
            }
            action => match hub.update(cx, |hub, cx| hub.act(&session_id, action, cx)) {
                Ok(future) => PeerReply::Later(future.boxed()),
                Err(error) => PeerReply::Now(Err(error)),
            },
        }
    }

    /// Shows the access card, unless the request can't be granted anyway.
    fn computer_access(
        &mut self,
        caller: &Entity<Session>,
        apps: Vec<String>,
        reason: String,
        patient: bool,
        cx: &mut Context<Self>,
    ) -> PeerReply {
        let hub = computer_use::hub(cx);
        let session_id = caller.read(cx).id().to_string();
        let kind = hub.read(cx).kind();
        match computer_use::desktop::preflight(kind) {
            Ok(()) => {}
            Err(Preflight::Unsupported(message)) => return PeerReply::Now(Err(message)),
            Err(Preflight::Permissions {
                missing,
                settings_url,
            }) => {
                let missing = missing.join(" and ");
                caller.update(cx, |s, cx| {
                    s.push_computer_notice(
                        format!(
                            "Computer use needs the {missing} permission. Grant it to Girard in \
System Settings → Privacy & Security, then restart Girard."
                        ),
                        cx,
                    )
                });
                open::that_detached(settings_url).ok();
                return PeerReply::Now(Err(format!(
                    "Girard doesn't have macOS's {missing} permission yet. System Settings is \
open for the user to grant it; they need to restart Girard after. Tell the user."
                )));
            }
        }
        if let Some(holder) = hub.read(cx).held_by_other(&session_id) {
            return PeerReply::Now(Err(format!(
                "\"{holder}\" is using the computer. Only one session can at a time; try again \
once it's done."
            )));
        }
        // The apps it has keep their approval: the card asks only about the
        // new ones, and allowing grants all of them, also when the session
        // ended while the card waited.
        let (kept, new) = match hub.read(cx).active() {
            Some(active) if active.session_id == session_id => {
                let new: Vec<String> = apps
                    .into_iter()
                    .filter(|a| !policy::approved(&active.grant.apps, a))
                    .collect();
                if new.is_empty() || !active.grant.enforce {
                    return PeerReply::Now(Ok(granted(
                        &active.grant.names,
                        active.grant.enforce,
                        &active.displays,
                    )));
                }
                (active.grant.names.clone(), new)
            }
            _ => (Vec::new(), apps),
        };
        let view = AccessView::new(&new, reason, !kind.enforceable(), kept.clone());
        let apps: Vec<String> = kept.into_iter().chain(new).collect();
        let request_id = format!("computer-{}", uuid::Uuid::new_v4().simple());
        let (reply, answer) = oneshot::channel();
        let (gone, abandoned) = oneshot::channel::<()>();
        self.pending_computer.insert(
            request_id.clone(),
            PendingComputer {
                session: caller.downgrade(),
                apps,
                reply,
            },
        );
        caller.update(cx, |s, cx| {
            s.push_computer_access(request_id.clone(), view.to_value(), cx)
        });
        cx.spawn(async move |this, cx| {
            let timer = cx.background_executor().timer(decision_timeout(patient));
            let expired = matches!(
                futures::future::select(abandoned, timer).await,
                futures::future::Either::Right(_)
            );
            this.update(cx, |this, cx| {
                this.computer_request_ended(&request_id, expired, cx)
            })
            .ok();
        })
        .detach();
        PeerReply::Later(
            async move {
                // Dropped with this future when the harness gives up on the
                // call, which ends the request.
                let _gone = gone;
                answer
                    .await
                    .unwrap_or_else(|_| Err("The request was cancelled.".into()))
            }
            .boxed(),
        )
    }

    /// Ends a request the user didn't answer.
    fn computer_request_ended(&mut self, request_id: &str, expired: bool, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_computer.remove(request_id) else {
            return;
        };
        if expired {
            pending
                .reply
                .send(Ok(json!({
                    "status": "cancelled",
                    "reason": "The user didn't answer in time.",
                })))
                .ok();
        }
        if let Some(session) = pending.session.upgrade() {
            session.update(cx, |s, cx| s.cancel_mcp_request(request_id, cx));
        }
    }

    /// Applies the user's answer to an access card: starts or extends the
    /// session, which on Wayland first waits for the desktop's own dialog.
    pub(super) fn computer_decided(
        &mut self,
        request_id: &str,
        allow: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(PendingComputer {
            session,
            apps,
            reply,
        }) = self.pending_computer.remove(request_id)
        else {
            return;
        };
        if !allow {
            reply.send(Ok(json!({ "status": "denied" }))).ok();
            return;
        }
        let Some(session) = session.upgrade() else {
            reply.send(Err("Your session is gone.".into())).ok();
            return;
        };
        let (id, title) = {
            let s = session.read(cx);
            (s.id().to_string(), s.record.title.clone())
        };
        let hub = computer_use::hub(cx);
        let task = hub.update(cx, |hub, cx| hub.grant(id.clone(), title, apps, cx));
        cx.spawn(async move |_, cx| {
            let result = task.await;
            let answer = match result {
                Ok(displays) => hub
                    .read_with(cx, |hub, _| {
                        hub.active()
                            .filter(|a| a.session_id == id)
                            .map(|a| granted(&a.grant.names, a.grant.enforce, &displays))
                    })
                    .ok_or_else(|| "Computer use was stopped before it started.".to_string()),
                Err(error) => Err(error),
            };
            reply.send(answer).ok();
        })
        .detach();
    }

    /// Ends session `id`'s computer use, if it has it.
    pub(super) fn end_computer_use(&self, id: &str, reason: EndReason, cx: &mut Context<Self>) {
        if let Some(hub) = crate::hub::try_get::<computer_use::ComputerUse>(cx) {
            hub.update(cx, |hub, cx| hub.end_for(id, reason, cx));
        }
    }

    /// Notes a session's computer use in its chat as it starts and ends.
    pub(super) fn computer_use_event(
        &mut self,
        event: &computer_use::ComputerUseEvent,
        cx: &mut Context<Self>,
    ) {
        let (session_id, text) = match event {
            computer_use::ComputerUseEvent::Started { session_id } => (
                session_id,
                "Computer use started. Click or type in Girard to stop it.".to_string(),
            ),
            computer_use::ComputerUseEvent::Ended {
                session_id, reason, ..
            } => (
                session_id,
                format!("Computer use ended: {}.", reason.label()),
            ),
        };
        if let Some(session) = self.session_by_id(session_id, cx) {
            session.update(cx, |s, cx| s.push_computer_notice(text, cx));
        }
        cx.notify();
    }
}

/// The answer to a granted request.
fn granted(names: &[String], enforce: bool, displays: &[computer_use::desktop::Display]) -> Value {
    json!({
        "status": "granted",
        "apps": names,
        "scope": if enforce { "apps" } else { "whole_desktop" },
        "displays": displays
            .iter()
            .map(|d| json!({
                "index": d.index,
                "width": d.rect.width,
                "height": d.rect.height,
                "primary": d.primary,
            }))
            .collect::<Vec<_>>(),
        "next": "Take a screenshot before acting; coordinates are its pixels.",
    })
}
