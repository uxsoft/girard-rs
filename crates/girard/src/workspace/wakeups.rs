//! Answers the wake-up call tools and delivers wake-up calls once they fall due.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use super::*;
use crate::{
    local_server::{Sender, ToolCall},
    wakeups::{self, MAX_PER_SESSION, Wakeup, WakeupStore},
};

/// How often due wake-up calls are looked for.
const TICK: std::time::Duration = std::time::Duration::from_secs(15);
/// Failed deliveries before the user hears about it; the first ones are
/// usually just Girard still starting.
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
                    let now = Utc::now();
                    this.fire_due_wakeups(now, window, cx);
                    this.fire_due_automations(now, window, cx);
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
        call: ToolCall,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let session_id = caller.read(cx).id().to_string();
        let now = Utc::now();
        match call {
            ToolCall::ScheduleWakeup {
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
                    .map_err(|e| format!("Girard couldn't save the wake-up call: {e:#}"))?;
                caller.update(cx, |s, cx| {
                    s.info(
                        format!(
                            "Wake-up call scheduled for {}: {}",
                            wakeups::format_local(due),
                            crate::text::excerpt(&wakeup.message, 120)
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
            ToolCall::ListWakeups => {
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
            ToolCall::CancelWakeup { id } => {
                let own = self
                    .wakeups
                    .read(cx)
                    .get(&id)
                    .is_some_and(|w| w.session_id == session_id);
                if !own {
                    return Err("No such wake-up call of yours. See list_wakeups.".into());
                }
                self.cancel_wakeup(&id, false, cx)?;
                Ok(json!({ "cancelled": id }))
            }
            _ => Err("Not a wake-up call tool.".into()),
        }
    }

    /// Removes wake-up call `id` and notes it in its session's chat; says
    /// why it stays if the removal can't be saved.
    pub(super) fn cancel_wakeup(
        &mut self,
        id: &str,
        by_user: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let removed = self
            .wakeups
            .update(cx, |w, cx| w.remove(id, cx))
            .map_err(|e| format!("Couldn't cancel the wake-up call: {e:#}"))?;
        let Some(wakeup) = removed else {
            return Ok(());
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
        Ok(())
    }

    /// Drops the wake-up calls of a session that is gone or Done. One that
    /// can't be saved is logged; the next tick drops it again.
    pub(super) fn forget_wakeups(&mut self, session_id: &str, cx: &mut Context<Self>) {
        self.wakeups
            .update(cx, |w, cx| w.remove_for_session(session_id, cx))
            .ok();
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
            .filter(|r| r.ticket != Some(crate::session::TicketPhase::Done))
            .map(|r| r.id.clone())
            .collect();
        // One that can't be saved is logged and tried again next tick.
        self.wakeups
            .update(cx, |w, cx| {
                w.remove_where(|w| !live.contains(&w.session_id), cx)
            })
            .ok();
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
            // Wait out merges rather than queue the call in memory only.
            if session.read(cx).read_only() {
                continue;
            }
            // Saved as gone before delivery, so a delivered call never comes
            // back after a restart.
            let ids: HashSet<&str> = due.iter().map(|w| w.id.as_str()).collect();
            if let Err(error) = self.wakeups.update(cx, |w, cx| {
                w.remove_where(|w| ids.contains(w.id.as_str()), cx)
            }) {
                let error = format!("couldn't save wake-up calls: {error:#}");
                self.wakeup_failed(&session, &due, now, &error, window, cx);
                continue;
            }
            let body = wakeups::wakeup_body(&due, now);
            match self.deliver_peer_message(&session, Sender::Wakeup, &body, cx) {
                Ok(_) => {
                    for w in &due {
                        self.wakeup_retries.remove(&w.id);
                    }
                }
                Err(error) => {
                    if let Err(e) = self.wakeups.update(cx, |w, cx| w.restore(due.clone(), cx)) {
                        tracing::warn!("restoring wake-up calls of {session_id}: {e:#}");
                        let title = session.read(cx).record.title.clone();
                        window.push_notification(
                            format!("A wake-up call to \"{title}\" was lost: {e:#}"),
                            cx,
                        );
                        continue;
                    }
                    self.wakeup_failed(&session, &due, now, &error, window, cx);
                }
            }
        }
    }

    /// Holds `due` back for a while after a failed delivery; tells the user
    /// once it keeps failing.
    fn wakeup_failed(
        &mut self,
        session: &Entity<Session>,
        due: &[Wakeup],
        now: DateTime<Utc>,
        error: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut notify = false;
        for w in due {
            let retry = self.wakeup_retries.entry(w.id.clone()).or_default();
            retry.attempts += 1;
            retry.next_try = Some(now + wakeups::retry_delay(retry.attempts));
            if retry.attempts >= NOTIFY_AFTER_ATTEMPTS && !retry.notified {
                retry.notified = true;
                notify = true;
            }
        }
        let record = &session.read(cx).record;
        tracing::warn!("delivering wake-up call to {}: {error}", record.id);
        if notify {
            let title = record.title.clone();
            window.push_notification(
                format!(
                    "Couldn't deliver a wake-up call to \"{title}\": {error}. Girard will keep \
                     trying."
                ),
                cx,
            );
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
                        crate::text::excerpt(&w.message, 40)
                    ))
                    .icon(IconName::CircleX)
                    .on_click(move |_, window, cx| {
                        if let Ok(Err(error)) =
                            this.update(cx, |this, cx| this.cancel_wakeup(&id, true, cx))
                        {
                            window.push_notification(error, cx);
                        }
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
}
