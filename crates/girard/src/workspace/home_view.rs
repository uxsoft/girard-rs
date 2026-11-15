//! Home: today's calendar, what needs the user and the user's to-do list,
//! side by side in three columns, from the brief the Home brief agent
//! publishes.

use chrono::{DateTime, Local, Utc};

use super::home_setup::HomeSetup;
use super::*;
use crate::home::{self, Event, NeedsYou, SavedBrief, Todo, TodoSource};

const CALENDAR_WIDTH: f32 = 380.;

/// A to-do being edited in place; dropping it ends the edit's
/// subscription and input.
pub(super) struct TodoEdit {
    id: String,
    input: Entity<InputState>,
    _subscription: Subscription,
}
const TODO_WIDTH: f32 = 300.;
const CARD_RADIUS: f32 = 11.;
/// The time column of the calendar spine.
const TIME_WIDTH: f32 = 48.;
const SPINE_WIDTH: f32 = 20.;

/// `at` as the user's wall-clock time.
fn clock(at: DateTime<Utc>) -> String {
    at.with_timezone(&Local).format("%H:%M").to_string()
}

/// How long ago `at` was, in a few words.
fn ago(at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let minutes = (now - at).num_minutes().max(0);
    match minutes {
        0 => "just now".into(),
        1..=59 => format!("{minutes} min ago"),
        60..=1439 if home::is_today(at, now) => format!("{} h ago", minutes / 60),
        _ if minutes < 2 * 1440 => "yesterday".into(),
        _ => at.with_timezone(&Local).format("%-d %b").to_string(),
    }
}

/// The brief's events that are today's: those starting today, and any
/// still going since earlier. An older brief's are not.
fn todays_events(events: &[Event], now: DateTime<Utc>) -> Vec<&Event> {
    events
        .iter()
        .filter(|e| home::is_today(e.start, now) || (e.start <= now && e.end > now))
        .collect()
}

/// The event that comes next: the first one not over yet and not cancelled.
fn next_event(events: &[&Event], now: DateTime<Utc>) -> Option<usize> {
    events
        .iter()
        .position(|e| !e.cancelled && !e.all_day && e.end > now)
}

/// "in 22 min", "now", or `None` for an event more than a few hours off.
fn starts_in(event: &Event, now: DateTime<Utc>) -> Option<String> {
    let minutes = (event.start - now).num_minutes();
    match minutes {
        ..=0 => Some("now".into()),
        1..=59 => Some(format!("in {minutes} min")),
        60..=179 => Some(format!("in {} h {} min", minutes / 60, minutes % 60)),
        _ => None,
    }
}

impl Workspace {
    /// Whether Home fills the main pane.
    pub(super) fn home_shown(&self) -> bool {
        self.settings.home.open
            || (self.active.is_none()
                && self.settings.active_board.is_none()
                && !self.settings.all_boards.open
                && self.settings.home.automation_id.is_some())
    }

    pub(crate) fn open_home(&mut self, cx: &mut Context<Self>) {
        self.settings.home.open = true;
        self.settings.all_boards.open = false;
        self.settings.active_board = None;
        self.remember_target(crate::palette::Target::Home);
        self.switch_chat_search(None, cx);
        self.active = None;
        self.save_settings();
        cx.notify();
    }

    /// The sidebar's Home row, above everything else in the tree.
    pub(super) fn render_home_row(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let selected = self.home_shown();
        let brand = design::brand(cx);
        let now = Utc::now();
        let next = self.home.read(cx).brief().and_then(|saved| {
            let events = todays_events(&saved.brief.events, now);
            next_event(&events, now)
                .filter(|&ix| home::is_today(events[ix].start, now))
                .map(|ix| format!("Next {}", clock(events[ix].start)))
        });
        h_flex()
            .id("tree-home")
            .h(px(design::CONTROL))
            .flex_shrink_0()
            .w_full()
            .gap_2()
            .px_2()
            .rounded(theme.radius)
            .cursor_pointer()
            .text_sm()
            .when(selected, |d| {
                d.bg(theme.sidebar_accent)
                    .text_color(theme.sidebar_accent_foreground)
                    .font_semibold()
            })
            .when(!selected, |d| {
                d.hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
            })
            .child(
                Icon::new(Lucide::LayoutDashboard)
                    .size(px(design::ROW_ICON))
                    .text_color(if selected {
                        brand.accent_text
                    } else {
                        theme.muted_foreground
                    }),
            )
            .child(div().flex_1().min_w_0().truncate().child("Home"))
            .when_some(next, |d, next| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .font_medium()
                        .text_color(theme.muted_foreground)
                        .child(next),
                )
            })
            .tooltip(|window, cx| {
                gpui_kit::component::tooltip::Tooltip::new("Home")
                    .action(&crate::OpenHome, None)
                    .build(window, cx)
            })
            .on_click(cx.listener(|this, _, _, cx| this.open_home(cx)))
    }

    /// Makes the to-do inputs, and the clock that moves the now line.
    fn ensure_home_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.home_todo_input.is_some() {
            return;
        }
        let input = crate::form::input("Write a to-do and press Enter", "", false, window, cx);
        self._home_todo_input_subscription =
            Some(
                cx.subscribe_in(&input, window, |this, input, event, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        let text = input.read(cx).value().to_string();
                        if let Err(e) = this.home.update(cx, |h, cx| h.add(&text, None, cx)) {
                            window.push_notification(format!("Couldn't save the to-do: {e:#}"), cx);
                            return;
                        }
                        input.update(cx, |i, cx| i.set_value("", window, cx));
                    }
                }),
            );
        self.home_todo_input = Some(input);
        self._home_clock = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(60))
                    .await;
                let alive = this
                    .update(cx, |this, cx| {
                        if this.home_shown() {
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        }));
    }

    /// Edits to-do `todo` in place, saving the one being edited first.
    fn edit_todo(&mut self, todo: &Todo, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_todo_edit(window, cx);
        let input = crate::form::input("To-do", todo.text.clone(), false, window, cx);
        let id = todo.id.clone();
        let subscription = cx.subscribe_in(&input, window, move |this, _, event, window, cx| {
            let editing = this.home_todo_edit.as_ref().is_some_and(|e| e.id == id);
            if editing && matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.finish_todo_edit(window, cx);
            }
        });
        input.update(cx, |i, cx| i.focus(window, cx));
        self.home_todo_edit = Some(TodoEdit {
            id: todo.id.clone(),
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    /// Saves the to-do being edited in place, if one is, and ends the edit.
    fn finish_todo_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.home_todo_edit.take() else {
            return;
        };
        let text = edit.input.read(cx).value().to_string();
        if let Err(e) = self.home.update(cx, |h, cx| h.edit(&edit.id, &text, cx)) {
            window.push_notification(format!("Couldn't save the to-do: {e:#}"), cx);
        }
        cx.notify();
    }

    pub(super) fn render_home(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.ensure_home_inputs(window, cx);
        let theme = cx.theme().clone();
        let now = Utc::now();
        let brief = self.home.read(cx).brief().cloned();
        let set_up = self.home_automation(cx);
        let running = self.home_running(cx);
        let today = now.with_timezone(&Local).format("%A %-d %B").to_string();
        let status = match (&brief, &set_up) {
            (_, None) => None,
            (Some(b), Some(a)) => Some(match a.next_run_at {
                Some(next) if a.enabled => format!(
                    "Brief updated {} · next {}",
                    clock(b.published_at),
                    clock(next)
                ),
                _ => format!("Brief updated {}", clock(b.published_at)),
            }),
            (None, Some(_)) => Some("No brief yet".into()),
        };
        let header = design::header_bar(cx)
            .px_4()
            .gap_3()
            .child(div().text_sm().font_semibold().child("Home"))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(today),
            )
            .child(div().flex_1())
            .when_some(status, |d, status| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(status),
                )
            })
            .when(set_up.is_some(), |d| {
                let button = crate::design::compact_button("home-refresh");
                // A spinner view turns without redrawing the workspace.
                let button = if running {
                    button.accessibility_label("Writing…").child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(self.home_spinner.clone())
                            .child("Writing…"),
                    )
                } else {
                    button.icon(Icon::new(Lucide::RefreshCw)).label("Refresh")
                };
                d.child(
                    button
                        .xsmall()
                        .ghost()
                        .disabled(running)
                        .on_click(cx.listener(|this, _, _, cx| this.refresh_home_now(cx))),
                )
            });
        let body = if set_up.is_none() {
            self.render_home_setup(&theme, cx)
        } else {
            h_flex()
                .flex_1()
                .min_h_0()
                .items_start()
                .gap_5()
                .px_5()
                .pt_4()
                .pb_5()
                .child(self.render_home_calendar(brief.as_ref(), running, now, &theme, cx))
                .child(self.render_home_needs_you(brief.as_ref(), running, now, &theme, cx))
                .child(self.render_home_todos(&theme, window, cx))
                .into_any_element()
        };
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(theme.background)
            .child(header)
            .children(self.render_home_banner(brief.as_ref(), now, &theme, cx))
            .child(body)
            .into_any_element()
    }

    /// What stands between the user and a fresh brief, if anything.
    fn render_home_banner(
        &self,
        brief: Option<&SavedBrief>,
        now: DateTime<Utc>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let set_up = self.settings.home.automation_id.is_some();
        let banner = |danger: bool| {
            h_flex()
                .mx_5()
                .mt_3()
                .px_3()
                .py_2()
                .gap_3()
                .items_center()
                .rounded(theme.radius)
                .text_xs()
                .when(danger, |d| {
                    d.bg(theme.danger.opacity(0.08)).text_color(theme.danger)
                })
                .when(!danger, |d| {
                    d.bg(theme.muted).text_color(theme.muted_foreground)
                })
        };
        let retry = |id: &'static str, label: &'static str| {
            crate::design::compact_button(id)
                .label(label)
                .xsmall()
                .ghost()
                .on_click(cx.listener(|this, _, window, cx| this.set_up_home(window, cx)))
        };
        let text = |s: String| div().flex_1().min_w_0().child(s);
        Some(match &self.home_setup {
            HomeSetup::NeedsConsent(_) => banner(true)
                .child(text(
                    "Your Microsoft 365 admin needs to approve Work IQ for your organization \
before Home can read your mail and calendar."
                        .into(),
                ))
                .child(
                    crate::design::compact_button("home-admin-help")
                        .label("Admin instructions")
                        .xsmall()
                        .ghost()
                        .on_click(|_, _, _| crate::launch::open_url(home::WORKIQ_ADMIN_URL)),
                )
                .child(retry("home-consent-retry", "Try again"))
                .into_any_element(),
            HomeSetup::Failed(error) => banner(true)
                .child(text(error.clone()))
                .child(retry("home-failed-retry", "Try again"))
                .into_any_element(),
            HomeSetup::Working(step) if set_up => banner(false)
                .child(self.home_banner_spinner.clone())
                .child(text((*step).into()))
                .into_any_element(),
            _ if set_up && !self.workiq_signed_in(cx) => banner(false)
                .child(text(
                    "Sign in to Work IQ so Home can read your mail and calendar.".into(),
                ))
                .child(retry("home-sign-in", "Sign in"))
                .into_any_element(),
            _ if set_up && !self.workiq_trusted(cx) => banner(false)
                .child(text(
                    "Unattended runs stop to ask before each Work IQ call. Let the Home brief use \
Work IQ without asking?"
                        .into(),
                ))
                .child(
                    crate::design::compact_button("home-trust")
                        .label("Allow")
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(|this, _, window, cx| this.trust_workiq(window, cx))),
                )
                .into_any_element(),
            _ => match brief {
                Some(b) if b.brief.status == home::BriefStatus::Error => banner(true)
                    .child(text(format!(
                        "The last run couldn't read Microsoft 365: {}",
                        b.brief.error.clone().unwrap_or_default()
                    )))
                    .child(
                        crate::design::compact_button("home-open-run")
                            .label("Open run")
                            .xsmall()
                            .ghost()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_home_runs(window, cx)),
                            ),
                    )
                    .into_any_element(),
                Some(b) if b.stale(now) => banner(false)
                    .child(text(format!(
                        "This brief is from {}; it may be out of date.",
                        ago(b.published_at, now)
                    )))
                    .into_any_element(),
                _ => return None,
            },
        })
    }

    /// Before Home is set up: what it needs, and the button that does it.
    fn render_home_setup(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let working = match &self.home_setup {
            HomeSetup::Working(step) => Some(*step),
            _ => None,
        };
        let error = match &self.home_setup {
            HomeSetup::Failed(error) => Some(error.clone()),
            HomeSetup::NeedsConsent(_) => Some(
                "Your Microsoft 365 admin needs to approve Work IQ for your organization first."
                    .into(),
            ),
            _ => None,
        };
        let line = |s: &'static str| div().text_sm().text_color(theme.muted_foreground).child(s);
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .p_6()
            .child(
                v_flex()
                    .max_w(px(520.))
                    .gap_3()
                    .p_6()
                    .rounded(px(CARD_RADIUS))
                    .border_1()
                    .border_color(theme.border)
                    .child(div().text_lg().font_semibold().child("Set up Home"))
                    .child(line(
                        "Home shows today's calendar, what needs you from Outlook and Teams, and \
your own to-do list.",
                    ))
                    .child(line(
                        "Girard adds Microsoft's Work IQ server and a Home brief agent that runs \
on weekdays every hour from 7:00 to 18:00. The agent only reads; you can change the schedule under \
Automations.",
                    ))
                    .child(line(
                        "You'll sign in to Microsoft 365 in your browser. Some organizations need \
an admin to approve Work IQ first.",
                    ))
                    .when_some(error, |d, error| {
                        d.child(div().text_xs().text_color(theme.danger).child(error))
                    })
                    .child(
                        h_flex().gap_2().child(
                            crate::design::button("home-set-up")
                                .primary()
                                .map(|b| match working {
                                    Some(step) => b.accessibility_label(step).child(
                                        h_flex()
                                            .gap_2()
                                            .items_center()
                                            .child(self.home_spinner.clone())
                                            .child(step),
                                    ),
                                    None => b.label("Set up Home"),
                                })
                                .disabled(working.is_some())
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.set_up_home(window, cx)),
                                ),
                        ),
                    ),
            )
            .into_any_element()
    }

    fn render_home_calendar(
        &self,
        brief: Option<&SavedBrief>,
        running: bool,
        now: DateTime<Utc>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let brand = design::brand(cx);
        let events = brief.map_or_else(Vec::new, |b| todays_events(&b.brief.events, now));
        let next = next_event(&events, now);
        let mut column = v_flex()
            .id("home-calendar")
            .w(px(CALENDAR_WIDTH))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .child(section_head(
                "Calendar",
                Some(count_label(events.len(), "event")),
                theme,
            ));
        if events.is_empty() {
            return column.child(empty_note(
                match (brief, running) {
                    (None, true) => "Reading your calendar…",
                    (None, false) => "No brief yet. Refresh to write one.",
                    (Some(b), _) if !home::is_today(b.published_at, now) => {
                        "Today's calendar comes with the next brief."
                    }
                    (Some(_), _) => "Nothing on your calendar today.",
                },
                theme,
            ));
        }
        let spine = |dot: Div| {
            div()
                .relative()
                .w(px(SPINE_WIDTH))
                .flex_shrink_0()
                .self_stretch()
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(px(SPINE_WIDTH / 2. - 0.5))
                        .w(px(1.))
                        .bg(theme.border),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(13.))
                        .left(px(SPINE_WIDTH / 2. - 4.5))
                        .child(dot),
                )
        };
        let dot = || div().size(px(9.)).rounded_full().border_1();
        let time = |text: String, strong: bool| {
            div()
                .w(px(TIME_WIDTH))
                .flex_shrink_0()
                .pt(px(9.))
                .text_sm()
                .text_right()
                .when(strong, |d| d.font_semibold().text_color(theme.foreground))
                .when(!strong, |d| {
                    d.font_medium().text_color(theme.muted_foreground)
                })
                .child(text)
        };
        let row = || h_flex().items_start().gap(px(10.));
        // All-day events first, then the day in order with the now line
        // before the first that hasn't started.
        let (all_day, timed): (Vec<_>, Vec<_>) =
            events.iter().enumerate().partition(|(_, e)| e.all_day);
        for (_, event) in all_day {
            column = column.child(
                row()
                    .child(time("All day".into(), false))
                    .child(spine(
                        dot()
                            .border_color(theme.muted_foreground)
                            .bg(theme.background),
                    ))
                    .child(event_card(event, false, None, theme, brand)),
            );
        }
        let mut now_drawn = false;
        for (ix, event) in timed {
            if !now_drawn && event.start > now {
                now_drawn = true;
                column = column.child(now_line(now, brand));
            }
            let is_next = next == Some(ix);
            let past = event.end <= now;
            let mark = if past || event.cancelled {
                dot().border_color(theme.border).bg(theme.border)
            } else if is_next {
                dot().border_color(brand.accent).bg(theme.background)
            } else {
                dot()
                    .border_color(theme.muted_foreground)
                    .bg(theme.background)
            };
            column = column.child(
                row()
                    .child(time(clock(event.start), is_next))
                    .child(spine(mark))
                    .child(event_card(
                        event,
                        past,
                        is_next.then(|| starts_in(event, now)).flatten(),
                        theme,
                        brand,
                    )),
            );
        }
        if !now_drawn {
            column = column.child(now_line(now, brand));
        }
        column
    }

    fn render_home_needs_you(
        &self,
        brief: Option<&SavedBrief>,
        running: bool,
        now: DateTime<Utc>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let brand = design::brand(cx);
        let items: &[NeedsYou] = brief.map_or(&[], |b| &b.brief.needs_you);
        let badge = (!items.is_empty()).then(|| {
            div()
                .px(px(6.))
                .rounded(px(4.))
                .bg(brand.accent_soft)
                .text_color(brand.accent_text)
                .text_xs()
                .font_semibold()
                .child(items.len().to_string())
                .into_any_element()
        });
        let mut panel = v_flex()
            .id("home-needs-you")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .px_3()
            .pb_3()
            .gap_2()
            .rounded(px(CARD_RADIUS))
            .bg(theme.sidebar)
            .child(section_head_with("Needs you", badge, theme));
        let Some(brief) = brief else {
            return panel.child(empty_note(
                if running {
                    "Reading your mail and Teams…"
                } else {
                    "No brief yet. Refresh to write one."
                },
                theme,
            ));
        };
        if let Some(headline) = &brief.brief.headline {
            panel = panel.child(
                div()
                    .px_1()
                    .pb_1()
                    .text_sm()
                    .text_color(theme.foreground)
                    .child(headline.clone()),
            );
        }
        if items.is_empty() {
            panel = panel.child(empty_note("Nothing waits on you.", theme));
        }
        for (ix, item) in items.iter().enumerate() {
            let copied = self.home.read(cx).has_todo_for(&item.id);
            let mut source = vec![item.source.label().to_uppercase()];
            source.extend(item.from.iter().map(|f| f.to_uppercase()));
            source.extend(item.at.map(|at| ago(at, now).to_uppercase()));
            source.extend(item.due.iter().map(|d| d.to_uppercase()));
            let urgent = ix == 0;
            let add = {
                let item = item.clone();
                cx.listener(move |this, _, window, cx| {
                    let source = TodoSource {
                        item_id: item.id.clone(),
                        link: item.link.clone(),
                    };
                    if let Err(e) = this
                        .home
                        .update(cx, |h, cx| h.add(&item.title, Some(source), cx))
                    {
                        window.push_notification(format!("Couldn't save the to-do: {e:#}"), cx);
                    }
                })
            };
            let actions = h_flex()
                .gap_1()
                .items_center()
                .when(copied, |d| {
                    d.child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(brand.accent_text)
                            .child("On your to-do"),
                    )
                })
                .child(div().flex_1())
                .when_some(item.link.clone(), |d, link| {
                    d.child(
                        crate::design::compact_button(SharedString::from(format!(
                            "home-open-{ix}"
                        )))
                        .icon(Lucide::ExternalLink)
                        .label(format!("Open in {}", item.source.app()))
                        .xsmall()
                        .ghost()
                        .on_click(move |_, _, _| crate::launch::open_url(&link)),
                    )
                })
                .when(!copied, |d| {
                    d.child(
                        crate::design::compact_button(SharedString::from(format!("home-add-{ix}")))
                            .icon(Lucide::Plus)
                            .label("To-do")
                            .xsmall()
                            .secondary()
                            .on_click(add),
                    )
                });
            panel = panel.child(
                v_flex()
                    .gap_1()
                    .p(px(12.))
                    .rounded(px(CARD_RADIUS))
                    .border_1()
                    .border_color(if urgent { brand.accent } else { theme.border })
                    .bg(theme.background)
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(if urgent {
                                brand.accent_text
                            } else {
                                theme.muted_foreground
                            })
                            .child(source.join(" · ")),
                    )
                    .child(div().text_sm().font_semibold().child(item.title.clone()))
                    .when_some(item.quote.clone(), |d, quote| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("“{quote}”")),
                        )
                    })
                    .child(actions),
            );
        }
        if !brief.brief.watch.is_empty() {
            panel = panel.child(section_head("Keep an eye on", None, theme).mt_2());
            for watch in &brief.brief.watch {
                panel = panel.child(
                    h_flex()
                        .items_start()
                        .gap(px(10.))
                        .px_1()
                        .text_sm()
                        .child(
                            div()
                                .mt(px(6.))
                                .size(px(7.))
                                .flex_shrink_0()
                                .rounded_full()
                                .bg(theme.warning),
                        )
                        .child(div().flex_1().min_w_0().child(watch.text.clone())),
                );
            }
        }
        if brief.brief.skipped > 0 {
            panel = panel.child(
                div()
                    .px_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "{} newsletters and notifications skipped",
                        brief.brief.skipped
                    )),
            );
        }
        panel
    }

    fn render_home_todos(
        &self,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let now = Utc::now();
        let home = self.home.read(cx);
        let open: Vec<Todo> = home.todos().iter().filter(|t| !t.done).cloned().collect();
        let done_today: Vec<Todo> = home
            .todos()
            .iter()
            .filter(|t| t.done && t.done_at.is_some_and(|at| home::is_today(at, now)))
            .cloned()
            .collect();
        let load_error = home.load_error().map(str::to_owned);
        let mut rail = v_flex()
            .id("home-todos")
            .w(px(TODO_WIDTH))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .pl_4()
            .border_l_1()
            .border_color(theme.sidebar_border)
            .child(section_head(
                "My to-do",
                Some(format!("{} open", open.len())),
                theme,
            ));
        if let Some(error) = load_error {
            rail = rail.child(div().pb_2().text_xs().text_color(theme.danger).child(error));
        }
        if let Some(input) = &self.home_todo_input {
            rail = rail.child(div().pb_2().child(Input::new(input).small()));
        }
        for todo in &open {
            rail = rail.child(self.render_todo_row(todo, theme, window, cx));
        }
        if open.is_empty() {
            rail = rail.child(empty_note("Nothing on your list.", theme));
        }
        if !done_today.is_empty() {
            rail = rail.child(
                div()
                    .pt_3()
                    .px_1()
                    .text_xs()
                    .font_semibold()
                    .text_color(theme.muted_foreground)
                    .child("Done today"),
            );
            for todo in &done_today {
                rail = rail.child(self.render_todo_row(todo, theme, window, cx));
            }
        }
        rail
    }

    fn render_todo_row(
        &self,
        todo: &Todo,
        theme: &Theme,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let brand = design::brand(cx);
        let id = todo.id.clone();
        let group = SharedString::from(format!("todo-{id}"));
        let check = div()
            .id(SharedString::from(format!("todo-check-{id}")))
            .mt(px(2.))
            .size(px(16.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .border_1()
            .cursor_pointer()
            .when(todo.done, |d| {
                d.bg(brand.accent).border_color(brand.accent).child(
                    Icon::new(Lucide::Check)
                        .size(px(11.))
                        .text_color(brand.on_accent),
                )
            })
            .when(!todo.done, |d| {
                d.border_color(theme.muted_foreground)
                    .bg(theme.background)
                    .hover(|d| d.border_color(brand.accent))
            })
            .on_click(cx.listener({
                let id = id.clone();
                move |this, _, window, cx| {
                    if let Err(e) = this.home.update(cx, |h, cx| h.toggle(&id, cx)) {
                        window.push_notification(format!("Couldn't save the to-do: {e:#}"), cx);
                    }
                }
            }));
        let editing = self
            .home_todo_edit
            .as_ref()
            .filter(|edit| edit.id == id)
            .map(|edit| edit.input.clone());
        let text: AnyElement = match editing {
            Some(input) => div()
                .flex_1()
                .min_w_0()
                .child(Input::new(&input).small())
                .into_any_element(),
            None => div()
                .id(SharedString::from(format!("todo-text-{id}")))
                .flex_1()
                .min_w_0()
                .text_sm()
                .when(todo.done, |d| {
                    d.line_through().text_color(theme.muted_foreground)
                })
                .child(todo.text.clone())
                .on_click(cx.listener({
                    let todo = todo.clone();
                    move |this, event: &ClickEvent, window, cx| {
                        if event.click_count() >= 2 {
                            this.edit_todo(&todo, window, cx);
                        }
                    }
                }))
                .into_any_element(),
        };
        let remove = div()
            .invisible()
            .group_hover(group.clone(), |d| d.visible())
            .child(
                crate::design::compact_button(SharedString::from(format!("todo-remove-{id}")))
                    .icon(Lucide::X)
                    .xsmall()
                    .ghost()
                    .tooltip("Remove")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Err(e) = this.home.update(cx, |h, cx| h.remove(&id, cx)) {
                            window
                                .push_notification(format!("Couldn't remove the to-do: {e:#}"), cx);
                        }
                    })),
            );
        h_flex()
            .group(group)
            .items_start()
            .gap(px(10.))
            .px_1()
            .py(px(6.))
            .rounded(theme.radius)
            .hover(|d| d.bg(theme.sidebar))
            .child(check)
            .child(text)
            .child(remove)
            .into_any_element()
    }
}

fn count_label(n: usize, what: &str) -> String {
    match n {
        1 => format!("1 {what}"),
        n => format!("{n} {what}s"),
    }
}

/// A column's heading: its name in small caps, and a note at the right.
fn section_head(title: &'static str, note: Option<String>, theme: &Theme) -> Div {
    section_head_with(
        title,
        note.map(|note| {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(note)
                .into_any_element()
        }),
        theme,
    )
}

fn section_head_with(title: &'static str, trailing: Option<AnyElement>, theme: &Theme) -> Div {
    h_flex()
        .h(px(36.))
        .flex_shrink_0()
        .items_center()
        .gap_2()
        .px_1()
        .child(
            div()
                .flex_1()
                .text_xs()
                .font_semibold()
                .text_color(theme.muted_foreground)
                .child(title.to_uppercase()),
        )
        .children(trailing)
}

fn empty_note(text: &'static str, theme: &Theme) -> Div {
    div()
        .px_1()
        .py_2()
        .text_sm()
        .text_color(theme.muted_foreground)
        .child(text)
}

/// The accent line across the calendar at the current time.
fn now_line(now: DateTime<Utc>, brand: design::Brand) -> Div {
    h_flex()
        .h(px(24.))
        .items_center()
        .gap(px(10.))
        .child(
            div()
                .w(px(TIME_WIDTH))
                .text_right()
                .text_sm()
                .font_semibold()
                .text_color(brand.accent_text)
                .child(clock(now)),
        )
        .child(
            div()
                .w(px(SPINE_WIDTH))
                .flex()
                .justify_center()
                .child(div().size(px(11.)).rounded_full().bg(brand.accent)),
        )
        .child(div().flex_1().h(px(2.)).rounded(px(1.)).bg(brand.accent))
}

fn event_card(
    event: &Event,
    past: bool,
    starts: Option<String>,
    theme: &Theme,
    brand: design::Brand,
) -> Div {
    let is_next = starts.is_some();
    let quiet = past || event.cancelled;
    let span = if event.all_day {
        None
    } else {
        Some(format!("{}–{}", clock(event.start), clock(event.end)))
    };
    let meta: Vec<String> = span
        .into_iter()
        .chain(event.location.clone())
        .chain(event.people.clone())
        .collect();
    let join = event.join_url.clone().filter(|_| !quiet);
    v_flex()
        .flex_1()
        .min_w_0()
        .my_1()
        .px_3()
        .py(px(9.))
        .gap_0p5()
        .rounded(px(CARD_RADIUS))
        .border_1()
        .border_color(if is_next { brand.accent } else { theme.border })
        .bg(theme.background)
        .text_sm()
        .child(
            h_flex()
                .gap_2()
                .items_baseline()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .when(!quiet, |d| d.font_semibold())
                        .when(quiet, |d| {
                            d.line_through().text_color(theme.muted_foreground)
                        })
                        .child(event.title.clone()),
                )
                .when_some(starts, |d, starts| {
                    d.child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .font_semibold()
                            .text_color(brand.accent_text)
                            .child(starts),
                    )
                }),
        )
        .when(!meta.is_empty() && !quiet, |d| {
            d.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(meta.join(" · ")),
            )
        })
        .when_some(event.prep.clone().filter(|_| !quiet), |d, prep| {
            d.child(
                div()
                    .mt_1()
                    .pt_1()
                    .border_t_1()
                    .border_color(theme.sidebar_border)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("Prep: {prep}")),
            )
        })
        .when_some(join, |d, url| {
            d.child(
                h_flex().mt_1().child(
                    crate::design::compact_button(SharedString::from(format!("join-{}", event.id)))
                        .icon(Lucide::Video)
                        .label("Join")
                        .xsmall()
                        .when(is_next, |b| b.primary())
                        .when(!is_next, |b| b.ghost())
                        .on_click(move |_, _, _| crate::launch::open_url(&url)),
                ),
            )
        })
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Duration, Utc};

    use super::{ago, next_event, starts_in, todays_events};
    use crate::home::Event;

    fn event(start: DateTime<Utc>, minutes: i64) -> Event {
        Event {
            id: "e".into(),
            title: "Review".into(),
            start,
            end: start + Duration::minutes(minutes),
            all_day: false,
            cancelled: false,
            location: None,
            join_url: None,
            people: None,
            prep: None,
        }
    }

    #[test]
    fn finds_the_next_event_and_when_it_starts() {
        let now = Utc::now();
        let mut events = [
            event(now - Duration::hours(2), 15),
            event(now + Duration::minutes(5), 30),
            event(now + Duration::minutes(22), 60),
        ];
        events[1].cancelled = true;
        let refs: Vec<_> = events.iter().collect();
        assert_eq!(next_event(&refs, now), Some(2));
        assert_eq!(starts_in(&events[2], now).as_deref(), Some("in 22 min"));
        assert_eq!(
            starts_in(&event(now - Duration::minutes(3), 30), now).as_deref(),
            Some("now")
        );
        assert_eq!(starts_in(&event(now + Duration::hours(5), 30), now), None);
    }

    #[test]
    fn keeps_only_todays_events() {
        let now = Utc::now();
        let events = vec![
            event(now - Duration::days(3), 30),
            event(now - Duration::days(1), 3 * 24 * 60),
            event(now + Duration::minutes(5), 30),
        ];
        let today: Vec<_> = todays_events(&events, now)
            .into_iter()
            .map(|e| e.start)
            .collect();
        // An event from days ago is gone; one still going stays.
        assert!(!today.contains(&events[0].start));
        assert!(today.contains(&events[1].start));
    }

    #[test]
    fn says_how_long_ago() {
        let now = Utc::now();
        assert_eq!(ago(now, now), "just now");
        assert_eq!(ago(now - Duration::minutes(40), now), "40 min ago");
        assert!(!ago(now - Duration::days(5), now).contains("ago"));
    }
}
