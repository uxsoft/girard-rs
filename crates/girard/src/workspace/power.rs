//! "Sleep / shut down when agents are done": armed from the command palette,
//! it waits until no agent works and no autopilot board has a next step,
//! counts down for a minute the user can cancel, then puts the computer to
//! sleep or shuts it down, once.

use super::*;
use crate::power::PowerAction;

/// Seconds the countdown gives the user to cancel.
pub(super) const COUNTDOWN_SECS: u64 = 60;
/// How often the armed workspace looks whether agents are done.
const TICK: std::time::Duration = std::time::Duration::from_secs(1);
/// The countdown's desktop notification, which replaces its last one.
const NOTIFICATION_TAG: &str = "girard-power";

/// What was armed, and where its countdown is.
pub(super) struct PowerArm {
    pub action: PowerAction,
    /// Seconds left, while counting down.
    pub remaining: Option<u64>,
    /// The countdown's dialog, while open.
    dialog: Option<CountdownDialog>,
    _tick: Task<()>,
}

/// The countdown's dialog.
struct CountdownDialog {
    view: Entity<PowerCountdownView>,
    /// The dialog's focus handle: it holds focus while the dialog is on top,
    /// and loses it to any dialog opened over it.
    focus: Option<FocusHandle>,
}

impl CountdownDialog {
    /// Closes the dialog when it is on top. Under another dialog, which
    /// closing would take away instead, it shows `phase` until the user
    /// closes it.
    fn close_or_show(self, phase: Phase, window: &mut Window, cx: &mut App) {
        if self
            .focus
            .as_ref()
            .is_some_and(|f| f.contains_focused(window, cx))
        {
            window.close_dialog(cx);
        } else {
            self.view.update(cx, |v, cx| {
                v.phase = phase;
                cx.notify();
            });
            window.refresh();
        }
    }
}

/// What the countdown dialog shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    /// Seconds left.
    Counting(u64),
    /// Agents work again; it is still armed.
    Waiting,
    /// No longer armed, saying why.
    Ended(String),
}

impl Workspace {
    /// Arms `action` for when every agent is done.
    pub(super) fn arm_power(
        &mut self,
        action: PowerAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.disarm_power(false, window, cx);
        let tick = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if this
                    .update_in(cx, |this, window, cx| this.power_tick(window, cx))
                    .is_err()
                {
                    return;
                }
            }
        });
        self.power = Some(PowerArm {
            action,
            remaining: None,
            dialog: None,
            _tick: tick,
        });
        window.push_notification(
            format!(
                "The computer will {} once all agents are done.",
                action.verb()
            ),
            cx,
        );
        self.power_tick(window, cx);
    }

    /// Disarms what was armed, telling so when `tell`.
    pub(super) fn disarm_power(&mut self, tell: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(arm) = self.power.take() else {
            return;
        };
        if let Some(dialog) = arm.dialog {
            dialog.close_or_show(Phase::Ended("Cancelled.".into()), window, cx);
        }
        if tell {
            window.push_notification(
                format!("Cancelled: the computer won't {}.", arm.action.verb()),
                cx,
            );
        }
        cx.notify();
    }

    /// The armed action, and whether its countdown runs.
    pub(super) fn power_armed(&self) -> Option<(PowerAction, bool)> {
        self.power
            .as_ref()
            .map(|arm| (arm.action, arm.remaining.is_some()))
    }

    /// Whether every agent is done: none works or is about to (a turn,
    /// background tasks, a queued or held message, a container being
    /// prepared), no ticket operation, worktree setup, code review or wait
    /// for a pull request's checks runs, and no autopilot board has a next
    /// step. Waiting for the user counts as done.
    pub(super) fn agents_done(&self, cx: &App) -> bool {
        let working = self.sessions.iter().any(|s| {
            let s = s.read(cx);
            s.is_working() || !s.queue.is_empty() || s.send_pending()
        });
        let workflow = &self.workflow;
        if working
            || !workflow.ticket_operations.is_empty()
            || !workflow.setup_runs.is_empty()
            || workflow.checks.any_waiting()
        {
            return false;
        }
        let reviewing = workflow.tickets.iter().any(|t| {
            t.review
                .as_ref()
                .is_some_and(|r| r.status == crate::kanban::ReviewStatus::Running)
                && !self.review_stalled(t, cx)
        });
        if reviewing {
            return false;
        }
        !self
            .projects
            .iter()
            .filter(|p| p.autopilot)
            .any(|p| self.autopilot_next_step(&p.id, cx))
    }

    /// Looks again whether agents are done: starts, advances or stops the
    /// countdown, and shows its dialog once no other dialog is in the way.
    pub(super) fn power_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(remaining) = self.power.as_ref().map(|arm| arm.remaining) else {
            return;
        };
        let done = self.agents_done(cx);
        match remaining {
            None if done => self.start_power_countdown(window, cx),
            None => {}
            Some(_) if !done => {
                let Some(arm) = self.power.as_mut() else {
                    return;
                };
                arm.remaining = None;
                let action = arm.action;
                if let Some(dialog) = arm.dialog.take() {
                    let on_top = dialog
                        .focus
                        .as_ref()
                        .is_some_and(|f| f.contains_focused(window, cx));
                    if on_top {
                        window.close_dialog(cx);
                    } else {
                        // Kept, to count down again once agents are done.
                        dialog.view.update(cx, |v, cx| {
                            v.phase = Phase::Waiting;
                            cx.notify();
                        });
                        arm.dialog = Some(dialog);
                        window.refresh();
                    }
                }
                window.push_notification(
                    format!(
                        "Agents started working again; the computer will {} when they're done.",
                        action.verb()
                    ),
                    cx,
                );
                cx.notify();
            }
            Some(left) => {
                let left = left.saturating_sub(1);
                if left == 0 {
                    self.fire_power(window, cx);
                    return;
                }
                if let Some(arm) = self.power.as_mut() {
                    arm.remaining = Some(left);
                }
                self.show_power_countdown(left, window, cx);
            }
        }
    }

    fn start_power_countdown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(arm) = self.power.as_mut() else {
            return;
        };
        arm.remaining = Some(COUNTDOWN_SECS);
        let action = arm.action;
        // A safety warning the user asked for: shown even with notifications
        // off.
        crate::notifications::show(
            NOTIFICATION_TAG,
            format!("{} in {COUNTDOWN_SECS} s", action.verb_ing()),
            "All agents are done. Open Girard to cancel.".into(),
            cx,
        );
        self.show_power_countdown(COUNTDOWN_SECS, window, cx);
        cx.notify();
    }

    /// Shows `left` seconds in the countdown's dialog, opening it when it
    /// isn't open and no other dialog is: one in the way now is tried again
    /// on the next tick.
    fn show_power_countdown(&mut self, left: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(arm) = self.power.as_mut() else {
            return;
        };
        if let Some(dialog) = &arm.dialog {
            dialog.view.update(cx, |v, cx| {
                v.phase = Phase::Counting(left);
                cx.notify();
            });
            window.refresh();
            return;
        }
        if window.has_active_dialog(cx) {
            return;
        }
        let action = arm.action;
        let view = cx.new(|_| PowerCountdownView {
            action,
            phase: Phase::Counting(left),
        });
        let workspace = cx.entity().downgrade();
        let shown = view.clone();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let phase = shown.read(cx).phase.clone();
            let handler = |kind: Choice| {
                let (workspace, view) = (workspace.clone(), shown.clone());
                move |window: &mut Window, cx: &mut App| {
                    workspace
                        .update(cx, |w, cx| w.power_dialog_choice(&view, kind, window, cx))
                        .ok();
                }
            };
            let escape = handler(Choice::Dismiss);
            let button = |id: &'static str, label: String, kind: Choice| {
                let run = handler(kind);
                crate::design::button(id)
                    .label(label)
                    .on_click(move |_, window, cx| {
                        run(window, cx);
                        window.close_dialog(cx);
                    })
            };
            let footer = h_flex().w_full().gap_2().justify_end();
            // No Enter: the countdown may open while the user types.
            let footer = match &phase {
                Phase::Counting(_) => footer
                    .child(button("power-cancel", "Cancel".into(), Choice::Cancel).ghost())
                    .child(
                        button("power-now", format!("{} now", action.label()), Choice::Now)
                            .with_variant(gpui_kit::component::button::ButtonVariant::Danger),
                    ),
                Phase::Waiting => footer
                    .child(button("power-cancel", "Cancel".into(), Choice::Cancel).ghost())
                    .child(button("power-keep", "Keep waiting".into(), Choice::Dismiss)),
                Phase::Ended(_) => {
                    footer.child(button("power-close", "Close".into(), Choice::Dismiss))
                }
            };
            alert
                .width(crate::design::layout_px(380.))
                .title(match phase {
                    Phase::Counting(_) => "All agents are done",
                    Phase::Waiting => "Agents are working again",
                    Phase::Ended(_) => "Not armed any more",
                })
                .child(shown.clone())
                .on_cancel(move |_, window, cx| {
                    escape(window, cx);
                    true
                })
                .footer(footer)
        });
        let focus = window.focused(cx);
        if let Some(arm) = self.power.as_mut() {
            arm.dialog = Some(CountdownDialog { view, focus });
        }
    }

    /// What the user chose in the countdown dialog `view`; the dialog
    /// closes itself.
    fn power_dialog_choice(
        &mut self,
        view: &Entity<PowerCountdownView>,
        choice: Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A dialog left from an earlier arming only closes.
        let Some(arm) = self.power.as_mut() else {
            return;
        };
        if arm.dialog.as_ref().is_none_or(|d| d.view != *view) {
            return;
        }
        // It closes itself: detached so nothing closes it twice.
        arm.dialog = None;
        let counting = arm.remaining.is_some();
        match choice {
            Choice::Now if counting => self.fire_power(window, cx),
            Choice::Cancel => self.disarm_power(true, window, cx),
            // Esc while counting stops it; while waiting, it only closes.
            Choice::Dismiss if counting => self.disarm_power(true, window, cx),
            Choice::Now | Choice::Dismiss => {}
        }
        cx.notify();
    }

    /// Disarms and does the armed action. A shutdown with unsaved edits in
    /// the canvas sleeps instead, so the edits aren't lost.
    pub(super) fn fire_power(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(arm) = self.power.take() else {
            return;
        };
        let mut action = arm.action;
        let unsaved = self.unsaved_canvas_files(cx);
        if action == PowerAction::ShutDown && !unsaved.is_empty() {
            action = PowerAction::Sleep;
            window.push_notification(
                format!(
                    "Slept instead of shutting down: {} has unsaved changes.",
                    unsaved.join(", ")
                ),
                cx,
            );
        }
        if let Some(dialog) = arm.dialog {
            let ended = Phase::Ended(format!("{}…", action.verb_ing()));
            dialog.close_or_show(ended, window, cx);
        }
        // What quitting saves; a shutdown ends Girard without asking.
        crate::window_state::save(window, cx);
        self.save_settings();
        let task = crate::power::run(action, cx);
        cx.spawn_in(window, async move |_, cx| {
            if let Err(err) = task.await {
                cx.update(|window, cx| {
                    window.push_notification(format!("Couldn't {}: {err}", action.verb()), cx)
                })
                .ok();
            }
        })
        .detach();
        cx.notify();
    }

    /// The canvas tabs with unsaved edits, by label.
    fn unsaved_canvas_files(&self, cx: &App) -> Vec<String> {
        self.settings
            .ui
            .canvas_tabs
            .values()
            .flat_map(|tabs| &tabs.tabs)
            .filter(|tab| self.canvas_tab_dirty(&tab.id, cx))
            .map(|tab| tab.label().to_string())
            .collect()
    }
}

/// A button, or Esc, in the countdown dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    Now,
    Cancel,
    /// Esc, "Keep waiting" or "Close".
    Dismiss,
}

/// The countdown in its dialog.
pub(super) struct PowerCountdownView {
    action: PowerAction,
    phase: Phase,
}

impl Render for PowerCountdownView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::ActiveTheme as _;
        div()
            .id("power-countdown")
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(match &self.phase {
                Phase::Counting(left) => format!(
                    "Every agent is done or waiting for you. {} in {left} s.",
                    self.action.verb_ing(),
                ),
                Phase::Waiting => format!(
                    "The computer will {} once they are done.",
                    self.action.verb()
                ),
                Phase::Ended(why) => why.clone(),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::COUNTDOWN_SECS;
    use crate::kanban::Stage;
    use crate::palette::{PaletteAction, Target};
    use crate::power::{PowerAction, PowerRunner};
    use crate::session::Status;
    use crate::workspace::qol_tests::{Fixture, add_ticket};
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::test::TestWindowExt as _;
    use std::{cell::RefCell, rc::Rc, time::Duration};

    /// A fixture whose power actions are only recorded.
    fn fixture() -> (Fixture, Rc<RefCell<Vec<PowerAction>>>) {
        let mut f = Fixture::new();
        let fired = Rc::new(RefCell::new(Vec::new()));
        let record = fired.clone();
        f.cx.update(|cx| {
            cx.set_global(PowerRunner(Box::new(move |action| {
                record.borrow_mut().push(action);
                Ok(())
            })))
        });
        (f, fired)
    }

    fn seconds(f: &mut Fixture, n: u64) {
        for _ in 0..n {
            f.cx.advance_clock(Duration::from_secs(1));
            f.cx.run_until_parked();
        }
    }

    fn shows_countdown(f: &mut Fixture) -> bool {
        f.window(|window, cx| {
            window.has_active_dialog(cx) && window.try_find("power-now").is_some()
        })
    }

    fn armed(f: &mut Fixture) -> Option<(PowerAction, bool)> {
        f.update(|w, _, _| w.power_armed())
    }

    fn set_status(f: &mut Fixture, status: Status) {
        let session = f.session.clone();
        f.update(|_, _, cx| session.update(cx, |s, _| s.preview_status(status)));
    }

    #[::core::prelude::v1::test]
    fn sleeps_once_every_agent_is_done() {
        let (mut f, fired) = fixture();
        set_status(&mut f, Status::Working);
        f.update(|w, window, cx| w.arm_power(PowerAction::Sleep, window, cx));
        seconds(&mut f, 3);
        assert_eq!(armed(&mut f), Some((PowerAction::Sleep, false)));

        set_status(&mut f, Status::Idle);
        seconds(&mut f, 1);
        assert_eq!(armed(&mut f), Some((PowerAction::Sleep, true)));
        assert!(shows_countdown(&mut f));

        seconds(&mut f, COUNTDOWN_SECS - 1);
        assert!(fired.borrow().is_empty());
        seconds(&mut f, 1);
        assert_eq!(*fired.borrow(), [PowerAction::Sleep]);
        assert_eq!(armed(&mut f), None, "one-shot");
        f.window(|window, cx| assert!(!window.has_active_dialog(cx)));
        seconds(&mut f, COUNTDOWN_SECS + 5);
        assert_eq!(fired.borrow().len(), 1);
    }

    #[::core::prelude::v1::test]
    fn work_starting_again_stops_the_countdown() {
        let (mut f, fired) = fixture();
        f.update(|w, window, cx| w.arm_power(PowerAction::ShutDown, window, cx));
        assert_eq!(armed(&mut f), Some((PowerAction::ShutDown, true)));
        seconds(&mut f, 10);
        set_status(&mut f, Status::Working);
        seconds(&mut f, 1);
        assert_eq!(armed(&mut f), Some((PowerAction::ShutDown, false)));
        f.window(|window, cx| assert!(!window.has_active_dialog(cx)));
        seconds(&mut f, COUNTDOWN_SECS * 2);
        assert!(fired.borrow().is_empty());
    }

    #[::core::prelude::v1::test]
    fn waiting_for_the_user_counts_as_done() {
        let (mut f, _) = fixture();
        set_status(&mut f, Status::NeedsInput);
        assert!(f.update(|w, _, cx| w.agents_done(cx)));
        set_status(&mut f, Status::Working);
        assert!(!f.update(|w, _, cx| w.agents_done(cx)));
    }

    #[::core::prelude::v1::test]
    fn an_autopilot_with_a_next_step_is_not_done() {
        let (mut f, _) = fixture();
        let project = f.project.clone();
        f.update(|w, window, cx| {
            add_ticket(w, &project, "Next", Stage::Todo, window, cx);
            w.workflow.tickets.last_mut().unwrap().stage = Stage::Todo;
            assert!(w.agents_done(cx), "autopilot off");
            w.projects[0].autopilot = true;
            assert!(!w.agents_done(cx), "autopilot would start the ticket");
        });
    }

    #[::core::prelude::v1::test]
    fn the_palette_arms_and_cancels() {
        let (mut f, fired) = fixture();
        let keys = |f: &mut Fixture| {
            f.update(|w, _, cx| {
                w.palette_entries(cx)
                    .into_iter()
                    .map(|e| e.target.key())
                    .filter(|k| k.starts_with("action:power:"))
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(
            keys(&mut f),
            ["action:power:sleep", "action:power:shutdown"]
        );
        set_status(&mut f, Status::Working);
        f.update(|w, window, cx| {
            w.run_palette_target(
                Target::Action(PaletteAction::PowerWhenDone(PowerAction::Sleep)),
                window,
                cx,
            )
        });
        assert_eq!(keys(&mut f), ["action:power:cancel"]);
        f.update(|w, window, cx| {
            w.run_palette_target(
                Target::Action(PaletteAction::CancelPowerWhenDone),
                window,
                cx,
            )
        });
        assert_eq!(armed(&mut f), None);
        set_status(&mut f, Status::Idle);
        seconds(&mut f, COUNTDOWN_SECS + 2);
        assert!(fired.borrow().is_empty());
    }

    #[::core::prelude::v1::test]
    fn the_dialog_cancels() {
        let (mut f, fired) = fixture();
        f.update(|w, window, cx| w.arm_power(PowerAction::Sleep, window, cx));
        assert!(shows_countdown(&mut f));
        f.press("escape");
        assert_eq!(armed(&mut f), None);
        f.update(|w, window, cx| w.arm_power(PowerAction::Sleep, window, cx));
        f.window(|window, cx| window.click("power-cancel", cx));
        assert_eq!(armed(&mut f), None);
        f.window(|window, cx| assert!(!window.has_active_dialog(cx)));
        f.update(|w, window, cx| w.arm_power(PowerAction::Sleep, window, cx));
        f.window(|window, cx| window.click("power-now", cx));
        assert_eq!(*fired.borrow(), [PowerAction::Sleep]);
        fired.borrow_mut().clear();
        seconds(&mut f, COUNTDOWN_SECS + 2);
        assert!(fired.borrow().is_empty());
    }

    /// Opens an unrelated question over whatever shows.
    fn open_other_dialog(f: &mut Fixture) {
        f.update(|_, window, cx| {
            crate::confirm::Confirm::new("Quit Girard?", "Quit").open(window, cx, |_, _| true);
        });
    }

    #[::core::prelude::v1::test]
    fn a_failed_turn_with_work_left_is_not_done() {
        let (mut f, _) = fixture();
        let session = f.session.clone();
        f.update(|_, _, cx| {
            session.update(cx, |s, _| {
                s.preview_background_tasks(vec![agent_core::BackgroundTask {
                    id: "t1".into(),
                    kind: "local_bash".into(),
                    description: "npm test".into(),
                }]);
                s.preview_status(Status::Error);
            })
        });
        f.update(|w, _, cx| {
            assert_eq!(session.read(cx).status(), Status::Error);
            assert!(!w.agents_done(cx));
        });
    }

    #[::core::prelude::v1::test]
    fn the_countdown_shows_once_another_dialog_closes() {
        let (mut f, fired) = fixture();
        open_other_dialog(&mut f);
        f.update(|w, window, cx| w.arm_power(PowerAction::Sleep, window, cx));
        assert_eq!(armed(&mut f), Some((PowerAction::Sleep, true)));
        assert!(!f.shows("power-now"));
        seconds(&mut f, 5);
        assert!(!f.shows("power-now"), "not over the other dialog");
        f.window(|window, cx| window.click("confirm-cancel", cx));
        seconds(&mut f, 1);
        assert!(shows_countdown(&mut f));
        f.window(|window, cx| window.click("power-cancel", cx));
        assert_eq!(armed(&mut f), None);
        assert!(fired.borrow().is_empty());
    }

    #[::core::prelude::v1::test]
    fn stopping_leaves_a_dialog_opened_over_it() {
        let (mut f, fired) = fixture();
        f.update(|w, window, cx| w.arm_power(PowerAction::Sleep, window, cx));
        assert!(shows_countdown(&mut f));
        open_other_dialog(&mut f);
        set_status(&mut f, Status::Working);
        seconds(&mut f, 1);
        assert_eq!(armed(&mut f), Some((PowerAction::Sleep, false)));
        // The question stays on top; the countdown under it says it waits.
        assert!(f.shows("confirm-ok"));
        f.window(|window, cx| window.click("confirm-cancel", cx));
        assert!(f.shows("power-keep"));
        assert!(!f.shows("power-now"));
        // Done again, the same dialog counts down.
        set_status(&mut f, Status::Idle);
        seconds(&mut f, 1);
        assert!(shows_countdown(&mut f));
        seconds(&mut f, COUNTDOWN_SECS);
        assert_eq!(*fired.borrow(), [PowerAction::Sleep]);
        f.window(|window, cx| assert!(!window.has_active_dialog(cx)));
    }

    #[::core::prelude::v1::test]
    fn firing_leaves_a_dialog_opened_over_it() {
        let (mut f, fired) = fixture();
        f.update(|w, window, cx| w.arm_power(PowerAction::Sleep, window, cx));
        open_other_dialog(&mut f);
        seconds(&mut f, COUNTDOWN_SECS);
        assert_eq!(*fired.borrow(), [PowerAction::Sleep]);
        assert!(f.shows("confirm-ok"), "the question isn't closed");
        f.window(|window, cx| window.click("confirm-cancel", cx));
        f.window(|window, cx| window.click("power-close", cx));
        f.window(|window, cx| assert!(!window.has_active_dialog(cx)));
    }

    #[::core::prelude::v1::test]
    fn cancelling_comes_first_in_the_palette() {
        let (mut f, _) = fixture();
        set_status(&mut f, Status::Working);
        f.update(|w, window, cx| w.arm_power(PowerAction::ShutDown, window, cx));
        let first = f.update(|w, _, cx| w.palette_entries(cx)[0].target.key());
        assert_eq!(first, "action:power:cancel");
    }

    #[::core::prelude::v1::test]
    fn a_worktree_setup_or_a_merge_waiting_for_checks_is_not_done() {
        let (mut f, _) = fixture();
        f.update(|w, _, cx| {
            assert!(w.agents_done(cx));
            w.workflow
                .setup_runs
                .insert("t1".into(), Default::default());
            assert!(!w.agents_done(cx), "setting up a worktree");
            w.workflow.setup_runs.clear();
            w.workflow.checks.preview_waiting("t1");
            assert!(!w.agents_done(cx), "waiting for a pull request's checks");
        });
    }
}
