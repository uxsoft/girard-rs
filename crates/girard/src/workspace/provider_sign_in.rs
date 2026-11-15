//! Signing in to a provider again from a chat notice, when a harness's own
//! sign-in failed: progress goes to that chat, and every session the
//! failure stopped carries on once it's done.

use futures::StreamExt as _;
use providers::LoginPrompt;

use super::*;
use crate::provider_hub::{ProviderStatus, SignInProgress};

impl Workspace {
    pub(super) fn provider_sign_in(
        &mut self,
        session: &Entity<Session>,
        id: &str,
        cx: &mut Context<Self>,
    ) {
        let hub = self.hub.read(cx);
        let name = hub
            .providers()
            .iter()
            .find(|p| p.id() == id)
            .map_or_else(|| id.to_string(), |p| p.name());
        if matches!(hub.status(id), ProviderStatus::SigningIn(_)) {
            session.update(cx, |s, cx| {
                s.info(
                    format!("Already signing in to {name}: finish in your browser."),
                    cx,
                )
            });
            return;
        }
        session.update(cx, |s, cx| {
            s.info(format!("Sign in to {name} in your browser."), cx)
        });
        let mut progress = self.hub.update(cx, |h, cx| h.sign_in(id, cx));
        let session = session.downgrade();
        let id = id.to_string();
        cx.spawn(async move |this, cx| {
            let mut result = Err("The sign-in was cancelled".to_string());
            while let Some(step) = progress.next().await {
                match step {
                    SignInProgress::Prompt(prompt) => {
                        let text = match prompt {
                            LoginPrompt::DeviceCode { url, code } => {
                                format!("Enter code {code} (copied) at {url}")
                            }
                            LoginPrompt::Browser { url, .. } => {
                                format!("If your browser didn't open, sign in at {url}")
                            }
                        };
                        session.update(cx, |s, cx| s.info(text, cx)).ok();
                    }
                    SignInProgress::Done(done) => {
                        result = done;
                        break;
                    }
                }
            }
            match result {
                Ok(()) => {
                    session
                        .update(cx, |s, cx| s.info(format!("Signed in to {name}."), cx))
                        .ok();
                    // One sign-in serves every session on it.
                    this.update(cx, |this, cx| {
                        for s in this.sessions.clone() {
                            s.update(cx, |s, cx| s.provider_signed_in(&id, cx));
                        }
                    })
                    .ok();
                }
                Err(err) => {
                    session
                        .update(cx, |s, cx| {
                            s.info(format!("Couldn't sign in to {name}: {err}"), cx)
                        })
                        .ok();
                }
            }
        })
        .detach();
    }
}
