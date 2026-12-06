//! Settings › Remote access's dialogs: Pair a device (the QR code, then
//! approving the device by its code) and Change relay (test, then use).

use std::time::Duration;

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, Theme, WindowExt as _,
    button::ButtonVariants as _,
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use remote_protocol::rpc::Role;

use super::RemoteHub;
use super::host::{self, TestResult};
use super::pairing::{Outcome, PairingView, qr_modules};

const WIDTH: f32 = 440.;
/// One QR module, in pixels.
const MODULE: f32 = 5.;

pub struct PairDialog {
    hub: Entity<RemoteHub>,
    role: Role,
    _timer: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl PairDialog {
    pub fn open(hub: Entity<RemoteHub>, window: &mut Window, cx: &mut App) {
        let view = cx.new(|cx| PairDialog::new(hub, window, cx));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .w(crate::design::layout_px(WIDTH))
                .child(view.clone())
        });
    }

    pub fn new(hub: Entity<RemoteHub>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        hub.update(cx, |hub, cx| hub.start_pairing(cx));
        Self::with_hub(hub, window, cx)
    }

    /// Shows whatever pairing the hub has, without starting one (previews).
    pub fn with_hub(hub: Entity<RemoteHub>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe_in(&hub, window, |_, hub, window, cx| {
                if let Some(PairingView::Finished(Outcome::Accepted { name, .. })) =
                    hub.read(cx).pairing().cloned()
                {
                    window.close_dialog(cx);
                    window.push_notification(format!("“{name}” is paired."), cx);
                }
                cx.notify();
            }),
            // Closing the dialog, however it closes, spends the offer.
            cx.on_release(|this, cx| {
                let finished =
                    matches!(this.hub.read(cx).pairing(), Some(PairingView::Finished(_)));
                if !finished {
                    this.hub.update(cx, |hub, cx| hub.cancel_pairing(cx));
                }
            }),
        ];
        // The countdown.
        let timer = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        Self {
            hub,
            role: Role::Full,
            _timer: timer,
            _subscriptions: subscriptions,
        }
    }

    fn header(icon: Lucide, title: String, theme: &Theme, cx: &App) -> Div {
        let brand = crate::design::brand(cx);
        h_flex()
            .gap_2p5()
            .pr_8()
            .child(
                div()
                    .size(px(24.))
                    .flex_shrink_0()
                    .rounded(theme.radius)
                    .bg(brand.accent_soft)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(icon).xsmall().text_color(brand.accent_text)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_base()
                    .font_semibold()
                    .child(title),
            )
    }

    fn render_waiting(
        &self,
        uri: &str,
        relay: &str,
        expires_at: i64,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let left = (expires_at - host::unix_now()).max(0);
        let uri_copy = uri.to_string();
        vec![
            Self::header(Lucide::Smartphone, "Pair a device".into(), theme, cx).into_any_element(),
            muted(
                "Scan this code with Girard on your iPhone, or choose Copy link and paste it into Girard on another computer. You’ll confirm the device here before it can connect.",
                theme,
            ),
            h_flex()
                .justify_center()
                .child(qr(uri, theme))
                .into_any_element(),
            h_flex()
                .justify_center()
                .gap_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(
                    div()
                        .size(px(7.))
                        .rounded_full()
                        .border_1()
                        .border_color(crate::design::brand(cx).accent),
                )
                .child("Waiting for a device · expires in")
                .child(
                    div()
                        .font_family(theme.mono_font_family.clone())
                        .text_color(theme.foreground)
                        .child(format!("{}:{:02}", left / 60, left % 60)),
                )
                .into_any_element(),
            v_flex()
                .gap_0p5()
                .px_3()
                .py_2()
                .rounded(px(9.))
                .bg(theme.secondary)
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Relay"),
                )
                .child(
                    div()
                        .text_xs()
                        .font_family(theme.mono_font_family.clone())
                        .truncate()
                        .child(relay.to_string()),
                )
                .into_any_element(),
            h_flex()
                .gap_2()
                .justify_end()
                .child(
                    crate::design::button("remote-pair-copy")
                        .label("Copy link")
                        .secondary()
                        .on_click(move |_, window, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(uri_copy.clone()));
                            window.push_notification("Copied the pairing link.", cx);
                        }),
                )
                .child(
                    crate::design::button("remote-pair-cancel")
                        .label("Cancel")
                        .ghost()
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                )
                .into_any_element(),
        ]
    }

    fn render_approve(
        &self,
        name: &str,
        code: &str,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let (a, b) = code.split_at(code.len().min(3));
        // Saving the push key: one approval at a time.
        let approving = self.hub.read(cx).approving();
        let role = self.role;
        let segment = |id: &'static str, label: &'static str, value: Role, tip: &'static str| {
            crate::design::segment(id, role == value, cx)
                .label(label)
                .tooltip(tip)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.role = value;
                    cx.notify();
                }))
        };
        vec![
            Self::header(
                Lucide::ShieldCheck,
                format!("Allow “{name}” to control Girard?"),
                theme,
                cx,
            )
            .into_any_element(),
            muted(
                "Check that the device shows the same code. If it doesn’t, decline: someone else used this code.",
                theme,
            ),
            h_flex()
                .id("remote-pair-code")
                .justify_center()
                .gap_4()
                .py_1()
                .text_size(px(34.))
                .font_medium()
                .font_family(theme.mono_font_family.clone())
                .child(a.to_string())
                .child(b.to_string())
                .into_any_element(),
            h_flex()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .text_sm()
                        .font_medium()
                        .child("This device may"),
                )
                .child(
                    crate::design::segmented(cx)
                        .child(segment(
                            "remote-pair-role-full",
                            "Control",
                            Role::Full,
                            "Send messages, answer cards and move tickets",
                        ))
                        .child(segment(
                            "remote-pair-role-view",
                            "Only watch",
                            Role::View,
                            "See sessions and the board, and change nothing",
                        )),
                )
                .into_any_element(),
            h_flex()
                .gap_2()
                .justify_end()
                .child(
                    crate::design::button("remote-pair-allow")
                        .label("Allow")
                        .primary()
                        .loading(approving)
                        .disabled(approving)
                        .on_click(cx.listener(|this, _, _, cx| {
                            let role = this.role;
                            this.hub.update(cx, |hub, cx| hub.approve(role, cx));
                        })),
                )
                .child(
                    crate::design::button("remote-pair-decline")
                        .label("Decline")
                        .ghost()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.hub.update(cx, |hub, cx| hub.decline(cx));
                            window.close_dialog(cx);
                        })),
                )
                .into_any_element(),
        ]
    }

    fn render_message(
        &self,
        title: &str,
        text: String,
        retry: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        vec![
            Self::header(Lucide::Smartphone, title.into(), theme, cx).into_any_element(),
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(text)
                .into_any_element(),
            h_flex()
                .gap_2()
                .justify_end()
                .when(retry, |d| {
                    d.child(
                        crate::design::button("remote-pair-again")
                            .label("New code")
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.hub.update(cx, |hub, cx| hub.start_pairing(cx));
                            })),
                    )
                })
                .child(
                    crate::design::button("remote-pair-close")
                        .label("Close")
                        .ghost()
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                )
                .into_any_element(),
        ]
    }
}

impl Render for PairDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let pairing = self.hub.read(cx).pairing().cloned();
        let children = match pairing {
            None | Some(PairingView::Connecting) => self.render_message(
                "Pair a device",
                if pairing.is_none() {
                    "Making a code…".into()
                } else {
                    "A device scanned the code and is connecting…".into()
                },
                false,
                &theme,
                cx,
            ),
            Some(PairingView::Waiting {
                uri,
                relay,
                expires_at,
            }) => self.render_waiting(&uri, &relay, expires_at, &theme, cx),
            Some(PairingView::Approve { name, code, .. }) => {
                self.render_approve(&name, &code, &theme, cx)
            }
            Some(PairingView::Finished(outcome)) => {
                let (title, text) = match outcome {
                    Outcome::Accepted { name, .. } => ("Paired", format!("“{name}” is paired.")),
                    Outcome::Declined | Outcome::Cancelled => (
                        "Declined",
                        "The device wasn't let in. This code can't be used again.".into(),
                    ),
                    Outcome::Expired => (
                        "This code expired",
                        "Codes work for 5 minutes. Make a new one to try again.".into(),
                    ),
                    Outcome::Failed(reason) => (
                        "Pairing didn't work",
                        format!("{reason} This code can't be used again."),
                    ),
                };
                self.render_message(title, text, true, &theme, cx)
            }
        };
        v_flex().gap_4().children(children)
    }
}

fn muted(text: &'static str, theme: &Theme) -> AnyElement {
    div()
        .text_sm()
        .text_color(theme.muted_foreground)
        .child(text)
        .into_any_element()
}

/// The QR code for `text`: dark modules on white, with a quiet zone, in
/// both themes so every camera reads it.
fn qr(text: &str, theme: &Theme) -> AnyElement {
    let Some((width, modules)) = qr_modules(text) else {
        return div()
            .child("The pairing link is too long for a QR code.")
            .into_any_element();
    };
    let side = width as f32 * MODULE;
    let ink: Hsla = rgb(0x0D0D0D).into();
    let paper: Hsla = rgb(0xFFFFFF).into();
    div()
        .id("remote-pair-qr")
        .p(px(MODULE * 3.))
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.border)
        .bg(paper)
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    for (ix, dark) in modules.iter().enumerate() {
                        if !*dark {
                            continue;
                        }
                        let (row, col) = (ix / width, ix % width);
                        let origin = point(
                            bounds.origin.x + px(col as f32 * MODULE),
                            bounds.origin.y + px(row as f32 * MODULE),
                        );
                        window.paint_quad(fill(
                            Bounds::new(origin, size(px(MODULE), px(MODULE))),
                            ink,
                        ));
                    }
                },
            )
            .size(px(side)),
        )
        .into_any_element()
}

#[derive(Clone, Debug, PartialEq)]
pub enum TestState {
    Idle,
    Testing,
    Reached(TestResult),
    Failed(String),
}

pub struct ChangeRelayDialog {
    hub: Entity<RemoteHub>,
    input: Entity<InputState>,
    state: TestState,
    /// The text the last successful test was for.
    tested: Option<String>,
    _test: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl ChangeRelayDialog {
    pub fn open(hub: Entity<RemoteHub>, window: &mut Window, cx: &mut App) {
        let view = cx.new(|cx| ChangeRelayDialog::new(hub, window, cx));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title("Change relay")
                .w(crate::design::layout_px(WIDTH))
                .child(view.clone())
        });
    }

    pub fn new(hub: Entity<RemoteHub>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let current = hub.read(cx).prefs().relay_url.clone();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("wss://relay.example.com")
                .default_value(current)
        });
        let subscriptions = vec![cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::Change => {
                    if this.tested.as_deref() != Some(this.text(cx).as_str()) {
                        this.state = TestState::Idle;
                        this.tested = None;
                        this._test = None;
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.test(cx),
                _ => {}
            },
        )];
        Self {
            hub,
            input,
            state: TestState::Idle,
            tested: None,
            _test: None,
            _subscriptions: subscriptions,
        }
    }

    fn text(&self, cx: &App) -> String {
        self.input.read(cx).value().trim().to_string()
    }

    #[cfg(test)]
    pub fn preview_state(&mut self, state: TestState, cx: &mut Context<Self>) {
        if matches!(state, TestState::Reached(_)) {
            self.tested = Some(self.text(cx));
        }
        self.state = state;
        cx.notify();
    }

    pub fn test(&mut self, cx: &mut Context<Self>) {
        let url = self.text(cx);
        self.state = TestState::Testing;
        self.tested = None;
        let task = cx.spawn(async move |this, cx| {
            let tried = url.clone();
            let result = crate::runtime::on_tokio(host::test_relay(url)).await;
            this.update(cx, |this, cx| {
                if this.text(cx) != tried {
                    return;
                }
                match result {
                    Ok(found) => {
                        this.state = TestState::Reached(found);
                        this.tested = Some(tried);
                    }
                    Err(err) => this.state = TestState::Failed(format!("{err:#}")),
                }
                cx.notify();
            })
            .ok();
        });
        self._test = Some(task);
        cx.notify();
    }

    fn can_use(&self, cx: &App) -> bool {
        matches!(self.state, TestState::Reached(_))
            && self.tested.as_deref() == Some(&self.text(cx))
    }
}

impl Render for ChangeRelayDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let can_use = self.can_use(cx);
        let testing = self.state == TestState::Testing;
        let empty = self.text(cx).is_empty();
        let status = match &self.state {
            TestState::Idle => None,
            TestState::Testing => Some((
                theme.muted_foreground,
                theme.secondary,
                Lucide::LoaderCircle,
                "Testing…".to_string(),
            )),
            TestState::Reached(found) => Some((
                theme.success,
                theme.success.opacity(0.12),
                Lucide::Check,
                format!(
                    "Reached the relay · {} · {} ms",
                    found.relay,
                    found.latency.as_millis()
                ),
            )),
            TestState::Failed(reason) => Some((
                theme.danger,
                theme.danger.opacity(0.12),
                Lucide::CircleX,
                format!("Couldn’t reach it · {reason}"),
            )),
        };
        v_flex()
            .gap_3()
            .child(muted(
                "Test the new relay before you switch. Paired devices follow on their next connection.",
                &theme,
            ))
            .child(
                v_flex()
                    .gap_1p5()
                    .child(div().text_sm().font_medium().child("Relay URL"))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().min_w_0().child(Input::new(&self.input)))
                            .child(
                                crate::design::button("remote-relay-test")
                                    .label("Test")
                                    .secondary()
                                    .loading(testing)
                                    .disabled(empty || testing)
                                    .on_click(cx.listener(|this, _, _, cx| this.test(cx))),
                            ),
                    ),
            )
            .when_some(status, |d, (color, bg, icon, text)| {
                d.child(
                    h_flex()
                        .id("remote-relay-status")
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded(px(9.))
                        .bg(bg)
                        .text_xs()
                        .text_color(color)
                        .child(Icon::new(icon).xsmall())
                        .child(div().flex_1().min_w_0().child(text)),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        crate::design::button("remote-relay-use")
                            .label("Use this relay")
                            .primary()
                            .disabled(!can_use)
                            .on_click(cx.listener(|this, _, window, cx| {
                                if !this.can_use(cx) {
                                    return;
                                }
                                let url = this.text(cx);
                                let result = this.hub.update(cx, |hub, cx| hub.set_relay(url, cx));
                                if let Err(err) = result {
                                    window.push_notification(format!("Couldn't save: {err:#}"), cx);
                                }
                                window.close_dialog(cx);
                            })),
                    )
                    .child(
                        crate::design::button("remote-relay-cancel")
                            .label("Cancel")
                            .ghost()
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
            )
    }
}
