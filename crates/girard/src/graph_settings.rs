//! Settings › Microsoft 365: a checklist that walks the user through
//! registering an Entra app for Girard (areas, registration, redirect URI
//! and permissions, IDs and sign-in), then who is signed in and which
//! areas agents may use.

use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, Theme,
    button::ButtonVariants as _,
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::component::{Disableable as _, StyledExt as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::graph::{self, Area, GraphHub, auth, setup};

/// The setup steps, in order.
const STEPS: [&str; 4] = [
    "Choose what agents may use",
    "Register an app in Microsoft Entra",
    "Add the redirect URI and permissions",
    "Paste the IDs and sign in",
];

pub struct GraphSettings {
    hub: Entity<GraphHub>,
    tenant: Entity<InputState>,
    client_id: Entity<InputState>,
    /// Showing the checklist rather than the introduction.
    wizard: bool,
    /// Changing the app while signed in, from Edit app.
    editing: bool,
    /// Waiting for a sign-in started here, to show the result once done.
    awaiting_sign_in: bool,
    /// The checklist's open step, by index in [`STEPS`].
    step: usize,
    form_error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl GraphSettings {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = graph::hub(cx);
        let config = hub.read(cx).config().clone();
        let tenant = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Directory (tenant) ID, e.g. 9b1c7e52-… or contoso.onmicrosoft.com")
                .default_value(config.tenant.clone())
        });
        let client_id = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Application (client) ID")
                .default_value(config.client_id.clone())
        });
        let mut subscriptions = vec![cx.observe(&hub, |this, hub, cx| {
            let hub = hub.read(cx);
            if this.awaiting_sign_in && !hub.signing_in() {
                this.awaiting_sign_in = false;
                if hub.signed_in() && hub.error().is_none() {
                    this.editing = false;
                }
            }
            cx.notify();
        })];
        for input in [&tenant, &client_id] {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.form_error = None;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => this.save_and_sign_in(window, cx),
                    _ => {}
                },
            ));
        }
        let complete = config.complete();
        Self {
            hub,
            tenant,
            client_id,
            wizard: complete,
            editing: false,
            awaiting_sign_in: false,
            step: if complete { 3 } else { 0 },
            form_error: None,
            _subscriptions: subscriptions,
        }
    }

    #[cfg(test)]
    pub(crate) fn preview_step(&mut self, step: usize) {
        self.wizard = true;
        self.editing = true;
        self.step = step;
    }

    #[cfg(test)]
    pub(crate) fn preview_done(&mut self) {
        self.editing = false;
    }

    fn save_and_sign_in(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let tenant = self.tenant.read(cx).value().to_string();
        let client_id = self.client_id.read(cx).value().to_string();
        let saved = self
            .hub
            .update(cx, |hub, cx| hub.set_app(&tenant, &client_id, cx));
        match saved {
            Ok(()) => {
                self.form_error = None;
                self.awaiting_sign_in = true;
                self.hub.update(cx, |hub, cx| hub.sign_in(cx));
            }
            Err(err) => self.form_error = Some(format!("{err:#}")),
        }
        cx.notify();
    }

    fn set_area(&mut self, area: Area, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(err) = self.hub.update(cx, |hub, cx| hub.set_area(area, on, cx)) {
            window.push_notification(format!("Couldn't save: {err:#}"), cx);
        }
    }

    fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(err) = self.hub.update(cx, |hub, cx| hub.reset(cx)) {
            window.push_notification(format!("Couldn't save: {err:#}"), cx);
        }
        for input in [&self.tenant, &self.client_id] {
            input.update(cx, |i, cx| i.set_value("", window, cx));
        }
        self.wizard = true;
        self.editing = false;
        self.step = 0;
        cx.notify();
    }

    fn edit_app(&mut self, cx: &mut Context<Self>) {
        self.wizard = true;
        self.editing = true;
        self.step = 3;
        cx.notify();
    }

    // MARK: Pieces

    fn muted(text: impl Into<SharedString>, theme: &Theme) -> Div {
        div()
            .text_sm()
            .text_color(theme.muted_foreground)
            .child(text.into())
    }

    /// A value to copy into the Entra admin center: in a mono box, with
    /// a Copy button.
    fn copy_row(id: &'static str, value: String, theme: &Theme) -> AnyElement {
        let copied = value.clone();
        h_flex()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(crate::design::CONTROL))
                    .px_2p5()
                    .flex()
                    .items_center()
                    .rounded(theme.radius)
                    .bg(theme.muted)
                    .font_family(theme.mono_font_family.clone())
                    .text_xs()
                    .truncate()
                    .child(value),
            )
            .child(
                crate::design::button(id)
                    .icon(IconName::Copy)
                    .label("Copy")
                    .small()
                    .secondary()
                    .on_click(move |_, window, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                        window.push_notification("Copied", cx);
                    }),
            )
            .into_any_element()
    }

    fn open_button(id: &'static str, label: &'static str, url: String) -> AnyElement {
        crate::design::button(id)
            .icon(IconName::ExternalLink)
            .label(label)
            .small()
            .secondary()
            .on_click(move |_, _, _| crate::launch::open_url(&url))
            .into_any_element()
    }

    /// A step's number, or a check once it is done.
    fn step_badge(n: usize, done: bool, current: bool, theme: &Theme, cx: &App) -> Div {
        let brand = crate::design::brand(cx);
        let badge = div()
            .size(px(22.))
            .flex_shrink_0()
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .text_xs()
            .font_semibold();
        if done {
            badge
                .bg(theme.success)
                .text_color(theme.background)
                .child(Icon::new(IconName::Check).size(px(12.)))
        } else if current {
            badge
                .bg(brand.accent)
                .text_color(brand.on_accent)
                .child((n + 1).to_string())
        } else {
            badge
                .bg(theme.muted)
                .text_color(theme.muted_foreground)
                .child((n + 1).to_string())
        }
    }

    fn next_button(
        &self,
        id: &'static str,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        crate::design::button(id)
            .label(label)
            .small()
            .primary()
            .on_click(cx.listener(|this, _, _, cx| {
                this.step = (this.step + 1).min(STEPS.len() - 1);
                cx.notify();
            }))
            .into_any_element()
    }

    // MARK: Steps

    fn render_step_body(&self, step: usize, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let hub = self.hub.read(cx);
        let config = hub.config().clone();
        let areas = config.areas.clone();
        match step {
            0 => v_flex()
                .gap_1()
                .children(Area::ALL.into_iter().map(|area| {
                    let admin = area.scopes().iter().any(|s| s.admin);
                    h_flex()
                        .gap_3()
                        .py_1()
                        .child(
                            Checkbox::new(SharedString::from(format!("m365-area-{area:?}")))
                                .checked(areas.contains(&area))
                                .on_click(cx.listener(move |this, checked: &bool, window, cx| {
                                    this.set_area(area, *checked, window, cx)
                                })),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .text_sm()
                                        .font_medium()
                                        .child(area.label())
                                        .when(admin, |d| d.child(admin_chip(theme, cx))),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(area.description()),
                                ),
                        )
                }))
                .child(
                    h_flex()
                        .pt_2()
                        .gap_2()
                        .child(Self::muted(
                            "Reads run on their own. Sending, posting and changing anything always \
asks you first.",
                            theme,
                        ))
                        .child(div().flex_1())
                        .child(self.next_button("m365-next-0", "Next", cx)),
                )
                .into_any_element(),
            1 => v_flex()
                .gap_2()
                .child(Self::muted(
                    "Open the Microsoft Entra admin center, choose New registration, name it \
(for example “Girard”), keep “Accounts in this organizational directory only” and press Register. \
You need a work or school account that may register apps; if yours may not, ask your IT admin to \
do these steps and send you the two IDs.",
                    theme,
                ))
                .child(
                    h_flex()
                        .gap_2()
                        .child(Self::open_button(
                            "m365-open-register",
                            "Open App registrations",
                            setup::NEW_REGISTRATION_URL.into(),
                        ))
                        .child(div().flex_1())
                        .child(self.next_button("m365-next-1", "I've registered it", cx)),
                )
                .into_any_element(),
            2 => {
                let scopes = graph::scopes_for(&areas);
                let admin = scopes.iter().filter(|s| s.admin).count();
                v_flex()
                    .gap_2()
                    .child(Self::muted(
                        "In Authentication, add the platform “Mobile and desktop applications” \
with this redirect URI, then set “Allow public client flows” to Yes and save.",
                        theme,
                    ))
                    .child(Self::copy_row(
                        "m365-copy-redirect",
                        setup::REDIRECT_URI.into(),
                        theme,
                    ))
                    .child(Self::muted(
                        format!(
                            "In API permissions, choose Add a permission › Microsoft Graph › \
Delegated permissions and add these {}{}:",
                            scopes.len(),
                            match admin {
                                0 => String::new(),
                                n => format!(", {n} of them need an admin's approval"),
                            }
                        ),
                        theme,
                    ))
                    .child(
                        h_flex()
                            .gap_1()
                            .flex_wrap()
                            .children(scopes.iter().map(|s| {
                                div()
                                    .h(px(24.))
                                    .px_2()
                                    .flex()
                                    .items_center()
                                    .rounded(theme.radius)
                                    .bg(if s.admin {
                                        crate::design::brand(cx).accent_soft
                                    } else {
                                        theme.muted
                                    })
                                    .font_family(theme.mono_font_family.clone())
                                    .text_xs()
                                    .child(if s.admin {
                                        format!("{} · admin", s.name)
                                    } else {
                                        s.name.to_string()
                                    })
                            })),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                crate::design::button("m365-copy-scopes")
                                    .icon(IconName::Copy)
                                    .label("Copy list")
                                    .small()
                                    .secondary()
                                    .on_click({
                                        let list = setup::permission_list(&areas);
                                        move |_, window, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                list.clone(),
                                            ));
                                            window.push_notification("Copied", cx);
                                        }
                                    }),
                            )
                            .child(Self::open_button(
                                "m365-open-apps",
                                "Open app registrations",
                                setup::APP_LIST_URL.into(),
                            ))
                            .child(div().flex_1())
                            .child(self.next_button("m365-next-2", "I've done this", cx)),
                    )
                    .into_any_element()
            }
            _ => {
                let signing_in = hub.signing_in();
                let error = self.form_error.clone().or(hub.error().map(str::to_owned));
                let consent = error.as_deref().is_some_and(auth::needs_consent);
                v_flex()
                    .gap_3()
                    .child(Self::muted(
                        "Both IDs are on the app's Overview page. Signing in opens your browser.",
                        theme,
                    ))
                    .child(
                        h_flex()
                            .gap_3()
                            .child(
                                crate::form::field(
                                    "Directory (tenant) ID",
                                    None,
                                    Input::new(&self.tenant).small(),
                                    theme,
                                )
                                .flex_1(),
                            )
                            .child(
                                crate::form::field(
                                    "Application (client) ID",
                                    None,
                                    Input::new(&self.client_id).small(),
                                    theme,
                                )
                                .flex_1(),
                            ),
                    )
                    .when_some(error.filter(|_| !consent), |d, error| {
                        d.child(div().text_xs().text_color(theme.danger).child(error))
                    })
                    .when(consent, |d| {
                        d.child(self.render_consent(&config, theme, cx))
                    })
                    .child(
                        h_flex()
                            .gap_2()
                            .when(!config.client_id.is_empty(), |d| {
                                d.child(Self::open_button(
                                    "m365-open-overview",
                                    "Open the app",
                                    setup::app_page(&config.client_id, "Overview"),
                                ))
                            })
                            .child(div().flex_1())
                            .when(signing_in, |d| {
                                d.child(
                                    crate::design::button("m365-cancel-sign-in")
                                        .label("Cancel")
                                        .small()
                                        .ghost()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.hub.update(cx, |h, cx| h.cancel_sign_in(cx))
                                        })),
                                )
                            })
                            .child(
                                crate::design::button("m365-sign-in")
                                    .label(if signing_in {
                                        "Finish signing in in your browser…"
                                    } else {
                                        "Sign in"
                                    })
                                    .small()
                                    .primary()
                                    .disabled(signing_in)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.save_and_sign_in(window, cx)
                                    })),
                            ),
                    )
                    .into_any_element()
            }
        }
    }

    /// What to do when an admin has to approve permissions first.
    fn render_consent(
        &self,
        config: &graph::GraphConfig,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let areas = config.areas.clone();
        let admin_areas = setup::admin_areas(&areas);
        v_flex()
            .gap_2()
            .p_3()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.warning)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size(px(16.))
                            .text_color(theme.warning),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .child("Your admin needs to approve the app's permissions"),
                    ),
            )
            .child(Self::muted(
                "Send your IT admin this link; once they approve, sign in again. Some organizations \
need an admin to approve every permission of a new app; add all the permissions from setup to the \
app first, since the link approves only those. Where users may approve permissions themselves, \
turning off the areas marked “admin” also works.",
                theme,
            ))
            .child(Self::copy_row(
                "m365-copy-admin",
                setup::admin_consent_url(&config.tenant, &config.client_id),
                theme,
            ))
            .when(!admin_areas.is_empty(), |d| {
                d.child(
                    h_flex().gap_2().child(
                        crate::design::button("m365-without-admin")
                            .label(format!(
                                "Turn off {}",
                                admin_areas
                                    .iter()
                                    .map(|a| a.label())
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ))
                            .small()
                            .secondary()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                for area in &admin_areas {
                                    this.set_area(*area, false, window, cx);
                                }
                                this.hub.update(cx, |h, cx| h.clear_error(cx));
                            })),
                    ),
                )
            })
            .into_any_element()
    }

    fn render_intro(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let brand = crate::design::brand(cx);
        v_flex()
            .gap_5()
            .child(Self::muted(
                "Give agents your Outlook mail and calendar, Teams chats and meeting transcripts, \
OneDrive files and more. Girard talks to Microsoft Graph through an Entra app you register once in \
your organization; your sign-in stays in the system keychain.",
                theme,
            ))
            .child(
                h_flex()
                    .gap_4()
                    .p_5()
                    .rounded(theme.radius_lg)
                    .bg(brand.accent_soft)
                    .child(
                        Icon::new(crate::assets::BrandIcon::Microsoft)
                            .size(px(32.))
                            .flex_shrink_0(),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(div().font_semibold().child("Not connected"))
                            .child(Self::muted(
                                "Takes about six minutes. You need a work or school account that \
may register apps, or an IT admin who does it for you.",
                                theme,
                            )),
                    )
                    .child(
                        crate::design::button("m365-start")
                            .label("Set up Microsoft 365")
                            .small()
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.wizard = true;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                v_flex()
                    .child(
                        div()
                            .pb_1()
                            .text_xs()
                            .font_medium()
                            .text_color(theme.muted_foreground)
                            .child("What you'll do"),
                    )
                    .children(STEPS.iter().enumerate().map(|(n, step)| {
                        h_flex()
                            .gap_3()
                            .h(px(44.))
                            .when(n + 1 < STEPS.len(), |d| {
                                d.border_b_1().border_color(theme.border)
                            })
                            .text_sm()
                            .child(Self::step_badge(n, false, false, theme, cx))
                            .child(*step)
                    })),
            )
            .into_any_element()
    }

    fn render_wizard(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let brand = crate::design::brand(cx);
        let progress = h_flex().gap_1p5().children((0..STEPS.len()).map(|n| {
            div()
                .flex_1()
                .h(px(4.))
                .rounded(px(2.))
                .bg(if n <= self.step {
                    brand.accent
                } else {
                    theme.muted
                })
        }));
        let complete = self.hub.read(cx).config().complete();
        let start_over = complete.then(|| {
            crate::design::button("m365-start-over")
                .label("Start over")
                .small()
                .ghost()
                .on_click(cx.listener(|this, _, window, cx| this.reset(window, cx)))
        });
        let rows: Vec<AnyElement> = STEPS
            .iter()
            .enumerate()
            .map(|(n, title)| {
                let current = n == self.step;
                let done = n < self.step;
                let header = h_flex()
                    .id(SharedString::from(format!("m365-step-{n}")))
                    .gap_3()
                    .min_h(px(44.))
                    .cursor_pointer()
                    .child(Self::step_badge(n, done, current, theme, cx))
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .when(current, |d| d.font_semibold())
                            .when(!current && !done, |d| d.text_color(theme.muted_foreground))
                            .child(*title),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.step = n;
                        cx.notify();
                    }));
                if current {
                    v_flex()
                        .gap_2()
                        .p_4()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .child(header)
                        .child(self.render_step_body(n, theme, cx))
                        .into_any_element()
                } else {
                    div()
                        .px_4()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(header)
                        .into_any_element()
                }
            })
            .collect();
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_3()
                    .child(Self::muted(
                        format!("Step {} of {}", self.step + 1, STEPS.len()),
                        theme,
                    ))
                    .child(div().flex_1())
                    .children(start_over),
            )
            .child(progress)
            .children(rows)
            .into_any_element()
    }

    fn render_connected(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let hub = self.hub.read(cx);
        let config = hub.config().clone();
        let account = hub.account().cloned();
        let missing = hub.missing_scopes();
        let needs_admin = hub.needs_admin();
        let error = hub.error().map(str::to_owned);
        let brand = crate::design::brand(cx);
        let initials: String = account
            .as_ref()
            .map(|a| {
                a.name
                    .split_whitespace()
                    .filter_map(|w| w.chars().next())
                    .take(2)
                    .collect()
            })
            .unwrap_or_default();
        let card = h_flex()
            .gap_3()
            .p_4()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .size(px(36.))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(brand.accent_soft)
                    .text_color(brand.accent_text)
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_semibold()
                    .child(initials),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .gap_2()
                            .font_semibold()
                            .child(
                                account
                                    .as_ref()
                                    .map(|a| a.name.clone())
                                    .unwrap_or_else(|| "Signed in".into()),
                            )
                            .child(
                                div()
                                    .px_2()
                                    .rounded_full()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(theme.success)
                                    .bg(theme.success.opacity(0.12))
                                    .child("Connected"),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(format!(
                                "{}{} · app {}",
                                account
                                    .as_ref()
                                    .map(|a| a.email.clone())
                                    .unwrap_or_default(),
                                if account.is_some() { "" } else { "Checking…" },
                                config.client_id
                            )),
                    ),
            )
            .child(
                crate::design::button("m365-edit-app")
                    .label("Edit app")
                    .small()
                    .secondary()
                    .on_click(cx.listener(|this, _, _, cx| this.edit_app(cx))),
            )
            .child(
                crate::design::button("m365-sign-out")
                    .label("Sign out")
                    .small()
                    .ghost()
                    .on_click(
                        cx.listener(|this, _, _, cx| this.hub.update(cx, |h, cx| h.sign_out(cx))),
                    ),
            );
        let rows = Area::ALL.into_iter().map(|area| {
            let on = config.areas.contains(&area);
            let lacking: Vec<&str> = area
                .scopes()
                .iter()
                .map(|s| s.name)
                .filter(|s| missing.contains(s))
                .collect();
            let admin_lacking = area
                .scopes()
                .iter()
                .any(|s| s.admin && lacking.contains(&s.name));
            let note = if on && admin_lacking {
                Some((
                    theme.warning,
                    "Waiting for an admin to approve its permissions".to_string(),
                ))
            } else if on && !lacking.is_empty() {
                Some((
                    theme.warning,
                    "Sign in again to grant its permissions".to_string(),
                ))
            } else {
                None
            };
            h_flex()
                .gap_3()
                .min_h(px(48.))
                .border_b_1()
                .border_color(theme.border)
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().font_medium().child(area.label()))
                        .child(match note {
                            Some((color, note)) => div().text_xs().text_color(color).child(note),
                            None => div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(area.description()),
                        }),
                )
                .child(
                    crate::design::switch(SharedString::from(format!("m365-on-{area:?}")), cx)
                        .checked(on)
                        .small()
                        .on_click(cx.listener(move |this, checked: &bool, window, cx| {
                            this.set_area(area, *checked, window, cx)
                        })),
                )
        });
        v_flex()
            .gap_4()
            .child(card)
            .when_some(error, |d, error| {
                d.child(div().text_xs().text_color(theme.danger).child(error))
            })
            .when(!missing.is_empty(), |d| {
                d.child(
                    v_flex()
                        .gap_2()
                        .p_3()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.warning)
                        .child(div().text_sm().child(format!(
                            "The sign-in lacks {} for the areas turned on.",
                            missing.join(", ")
                        )))
                        .when(needs_admin, |d| {
                            d.child(Self::copy_row(
                                "m365-copy-admin-connected",
                                setup::admin_consent_url(&config.tenant, &config.client_id),
                                theme,
                            ))
                        })
                        .child(
                            h_flex().child(
                                crate::design::button("m365-sign-in-again")
                                    .label("Sign in again")
                                    .small()
                                    .secondary()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.hub.update(cx, |h, cx| h.sign_in(cx))
                                    })),
                            ),
                        ),
                )
            })
            .child(
                v_flex()
                    .child(
                        h_flex()
                            .pb_1()
                            .text_xs()
                            .font_medium()
                            .text_color(theme.muted_foreground)
                            .child(div().flex_1().child("Areas agents can use"))
                            .child("Writes ask first"),
                    )
                    .children(rows),
            )
            .child(Self::muted(
                "An area turned on later needs its permissions in the app, and a new sign-in. \
Single tools turn on and off under Girard tools › Microsoft 365.",
                theme,
            ))
            .into_any_element()
    }
}

fn admin_chip(theme: &Theme, cx: &App) -> Div {
    let brand = crate::design::brand(cx);
    div()
        .px_1p5()
        .rounded(theme.radius)
        .bg(brand.accent_soft)
        .text_color(brand.accent_text)
        .text_xs()
        .font_medium()
        .child("admin")
}

/// The status line under the section's title, and whether it needs the
/// user.
pub fn status(cx: &App) -> (String, bool) {
    let Some(hub) = crate::hub::try_get::<GraphHub>(cx) else {
        return ("Not connected".into(), false);
    };
    let hub = hub.read(cx);
    if hub.signed_in() {
        let on = hub.config().areas.len();
        (
            format!("Connected · {}", crate::text::count(on, "area", "areas")),
            !hub.missing_scopes().is_empty(),
        )
    } else if hub.config().complete() {
        ("Not signed in".into(), true)
    } else {
        ("Not connected".into(), false)
    }
}

impl Render for GraphSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let hub = self.hub.read(cx);
        let content = if let Some(error) = hub.load_error() {
            crate::mcp_settings::file_warning(error, &theme)
        } else if hub.signed_in() && !self.editing {
            self.render_connected(&theme, cx)
        } else if self.wizard || hub.config().complete() {
            self.render_wizard(&theme, cx)
        } else {
            self.render_intro(&theme, cx)
        };
        v_flex()
            .gap_3()
            .child(content)
            .children(crate::mcp_settings::keychain_warning(&theme))
    }
}
