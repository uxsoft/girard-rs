//! Answers the wake-up call tools and delivers wake-up calls once they fall due.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use super::*;
use crate::{
    peers::{self, PeerCall, Sender},
    wakeups::{self, MAX_PER_SESSION, Wakeup, WakeupStore},
};

/// How often due wake-up calls are looked for.
const TICK: std::time::Duration = std::time::Duration::from_secs(15);
/// Failed deliveries before the user hears about it; the first ones are
/// usually just Wisp still starting.
const NOTIFY_AFTER_ATTEMPTS: u32 = 3;

/// Deliveries of a wake-up call that failed so far.
#[derive(Default)]
pub(super) struct WakeupRetry {
    attempts: u32,
    next_try: Option<DateTime<Utc>>,
    notified: bool,
}

impl Workspace {
    /// Checks for due wake-up calls for as long as the workspace lives. Uses
    /// the wall clock, so sleep and restarts only delay them.
    pub(super) fn start_wakeups(
        store: &Entity<WakeupStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let fired = this.update_in(cx, |this, window, cx| {
                    this.fire_due_wakeups(Utc::now(), window, cx)
                });
                if fired.is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.observe(store, |_, _, cx| cx.notify())
    }

    pub(super) fn wakeup_call(
        &mut self,
        caller: &Entity<Session>,
        call: PeerCall,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let session_id = caller.read(cx).id().to_string();
        let now = Utc::now();
        match call {
            PeerCall::ScheduleWakeup {
                at,
                in_minutes,
                message,
            } => {
                let due = wakeups::resolve_due(at.as_deref(), in_minutes, now, &chrono::Local)?;
                let pending = self.wakeups.read(cx).for_session(&session_id).len();
                if pending >= MAX_PER_SESSION {
                    return Err(format!(
                        "You already have {MAX_PER_SESSION} wake-up calls pending. Cancel one \
with cancel_wakeup first."
                    ));
                }
                let wakeup = Wakeup {
                    id: uuid::Uuid::new_v4().to_string(),
                    session_id,
                    due_at: due,
                    created_at: now,
                    message,
                };
                self.wakeups
                    .update(cx, |w, cx| w.add(wakeup.clone(), cx))
                    .map_err(|e| format!("Wisp couldn't save the wake-up call: {e:#}"))?;
                caller.update(cx, |s, cx| {
                    s.info(
                        format!(
                            "Wake-up call scheduled for {}: {}",
                            wakeups::format_local(due),
                            peers::excerpt(&wakeup.message, 120)
                        ),
                        cx,
                    )
                });
                Ok(json!({
                    "id": wakeup.id,
                    "due_at": wakeups::rfc3339_local(due),
                    "now": wakeups::rfc3339_local(now),
                    "pending": pending + 1,
                }))
            }
            PeerCall::ListWakeups => {
                let list: Vec<Value> = self
                    .wakeups
                    .read(cx)
                    .for_session(&session_id)
                    .into_iter()
                    .map(|w| {
                        json!({
                            "id": w.id,
                            "due_at": wakeups::rfc3339_local(w.due_at),
                            "created_at": wakeups::rfc3339_local(w.created_at),
                            "message": w.message,
                        })
                    })
                    .collect();
                Ok(json!({ "now": wakeups::rfc3339_local(now), "wakeups": list }))
            }
            PeerCall::CancelWakeup { id } => {
                let own = self
                    .wakeups
                    .read(cx)
                    .get(&id)
                    .is_some_and(|w| w.session_id == session_id);
                if !own {
                    return Err("No such wake-up call of yours. See list_wakeups.".into());
                }
                self.cancel_wakeup(&id, false, cx);
                Ok(json!({ "cancelled": id }))
            }
            _ => Err("Not a wake-up call tool.".into()),
        }
    }

    /// Removes wake-up call `id` and notes it in its session's chat.
    pub(super) fn cancel_wakeup(&mut self, id: &str, by_user: bool, cx: &mut Context<Self>) {
        let Some(wakeup) = self.wakeups.update(cx, |w, cx| w.remove(id, cx)) else {
            return;
        };
        self.wakeup_retries.remove(id);
        if let Some(session) = self.session_by_id(&wakeup.session_id, cx) {
            session.update(cx, |s, cx| {
                s.info(
                    format!(
                        "Wake-up call for {} cancelled{}",
                        wakeups::format_local(wakeup.due_at),
                        if by_user { " by you" } else { "" }
                    ),
                    cx,
                )
            });
        }
    }

    pub(super) fn forget_wakeups(&mut self, session_id: &str, cx: &mut Context<Self>) {
        self.wakeups
            .update(cx, |w, cx| w.remove_for_session(session_id, cx));
    }

    fn session_by_id(&self, id: &str, cx: &App) -> Option<Entity<Session>> {
        self.sessions
            .iter()
            .find(|s| s.read(cx).id() == id)
            .cloned()
    }

    /// Delivers the wake-up calls due at `now`, one message per session, and
    /// drops those of sessions that are gone or Done.
    pub(super) fn fire_due_wakeups(
        &mut self,
        now: DateTime<Utc>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let live: HashSet<String> = self
            .sessions
            .iter()
            .map(|s| &s.read(cx).record)
            .filter(|r| r.ticket_stage != Some(crate::kanban::Stage::Done))
            .map(|r| r.id.clone())
            .collect();
        self.wakeups.update(cx, |w, cx| {
            w.remove_where(|w| !live.contains(&w.session_id), cx)
        });
        let pending: HashSet<String> = self
            .wakeups
            .read(cx)
            .all()
            .iter()
            .map(|w| w.id.clone())
            .collect();
        self.wakeup_retries.retain(|id, _| pending.contains(id));

        let due = wakeups::due_by_session(self.wakeups.read(cx).all(), now, |id| {
            self.wakeup_retries.get(id).and_then(|r| r.next_try)
        });
        for (session_id, due) in due {
            let Some(session) = self.session_by_id(&session_id, cx) else {
                continue;
            };
            let assistant = session.read(cx).record.assistant_id.is_some();
            // Wait out merges and assistant syncs rather than queue the call
            // in memory only.
            if session.read(cx).read_only() || (assistant && self.assistant_waiting(&session, cx)) {
                continue;
            }
            let body = wakeups::wakeup_body(&due, now);
            let result = if assistant {
                self.deliver_to_assistant(&session, Sender::Wakeup, &body, cx)
            } else {
                self.deliver_peer_message(&session, Sender::Wakeup, &body, cx)
            };
            match result {
                Ok(_) => {
                    let ids: HashSet<&str> = due.iter().map(|w| w.id.as_str()).collect();
                    self.wakeups.update(cx, |w, cx| {
                        w.remove_where(|w| ids.contains(w.id.as_str()), cx)
                    });
                    for id in ids {
                        self.wakeup_retries.remove(id);
                    }
                }
                Err(error) => {
                    let mut notify = false;
                    for w in &due {
                        let retry = self.wakeup_retries.entry(w.id.clone()).or_default();
                        retry.attempts += 1;
                        retry.next_try = Some(now + wakeups::retry_delay(retry.attempts));
                        if retry.attempts >= NOTIFY_AFTER_ATTEMPTS && !retry.notified {
                            retry.notified = true;
                            notify = true;
                        }
                    }
                    tracing::warn!("delivering wake-up call to {session_id}: {error}");
                    if notify {
                        let title = session.read(cx).record.title.clone();
                        window.push_notification(
                            format!(
                                "Couldn't deliver a wake-up call to \"{title}\": {error}. Wisp \
will keep trying."
                            ),
                            cx,
                        );
                    }
                }
            }
        }
    }

    /// The alarm clock shown on a session's sidebar row while it has wake-up
    /// calls pending; its menu cancels them.
    pub(super) fn wakeup_indicator(
        &self,
        session_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let pending = self.wakeups.read(cx).for_session(session_id);
        let next = pending.first()?;
        let mut tooltip = format!("Wake-up call: {}", wakeups::format_local(next.due_at));
        if pending.len() > 1 {
            tooltip.push_str(&format!(" (+{} more)", pending.len() - 1));
        }
        let this = cx.entity().downgrade();
        let menu = move |mut menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            for w in &pending {
                let (this, id) = (this.clone(), w.id.clone());
                menu = menu.item(
                    PopupMenuItem::new(format!(
                        "Cancel · {} · {}",
                        wakeups::format_local(w.due_at),
                        peers::excerpt(&w.message, 40)
                    ))
                    .icon(IconName::CircleX)
                    .on_click(move |_, _, cx| {
                        this.update(cx, |this, cx| this.cancel_wakeup(&id, true, cx))
                            .ok();
                    }),
                );
            }
            menu
        };
        Some(
            crate::design::compact_button(SharedString::from(format!("wakeups-{session_id}")))
                .icon(Icon::new(Lucide::AlarmClock))
                .xsmall()
                .ghost()
                .tooltip(tooltip)
                .dropdown_menu(menu)
                .into_any_element(),
        )
    }

    /// The next wake-up call of a session, for tooltips.
    pub(super) fn next_wakeup_label(&self, session_id: &str, cx: &App) -> Option<String> {
        self.wakeups
            .read(cx)
            .for_session(session_id)
            .first()
            .map(|w| format!("wakes {}", wakeups::format_local(w.due_at)))
    }
}
