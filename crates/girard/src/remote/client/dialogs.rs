//! Add a remote computer: paste the other computer's pairing link, compare
//! the code it shows, and wait for it to approve this one.

use crate::design::px;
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
use remote_protocol::pairing::PairingOffer;
use remote_protocol::rpc::Role;

use super::{PairState, RemoteComputers, computers};
use crate::movable_dialog::FitChildExt as _;
use crate::remote::host::unix_now;

const WIDTH: f32 = 440.;

pub struct AddComputerDialog {
    computers: Entity<RemoteComputers>,
    link: Entity<InputState>,
    name: Entity<InputState>,
    _timer: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl AddComputerDialog {
    /// Opens the dialog, returning its view.
    pub fn open(window: &mut Window, cx: &mut App) -> Entity<Self> {
        let view = cx.new(|cx| AddComputerDialog::new(window, cx));
        let shown = view.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .w(crate::design::layout_px(WIDTH))
                .fit_child(shown.clone())
        });
        view
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let computers = computers(cx);
        // A pairing left over from a dialog closed earlier is gone.
        computers.update(cx, |c, cx| c.cancel_pairing(cx));
        let link = crate::form::input("girard-pair:v1?relay=…", "", false, window, cx);
        let default_name = crate::remote::host::host_info().name;
        let name = crate::form::input("", default_name, false, window, cx);
        let subscriptions = vec![
            cx.subscribe_in(
                &link,
                window,
                |this, _, event: &InputEvent, _, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } => this.connect(cx),
                    _ => {}
                },
            ),
            cx.subscribe_in(&name, window, |this, _, event: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.connect(cx);
                }
            }),
            cx.observe(&computers, |_, _, cx| cx.notify()),
            // However it closes, a pairing still under way stops.
            cx.on_release(|this, cx| {
                let done = matches!(
                    this.computers.read(cx).pairing(),
                    Some(PairState::Paired { .. }) | None
                );
                if !done {
                    this.computers.update(cx, |c, cx| c.cancel_pairing(cx));
                }
            }),
        ];
        // The link's countdown.
        let timer = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        Self {
            computers,
            link,
            name,
            _timer: timer,
            _subscriptions: subscriptions,
        }
    }

    /// Fills the link field, as pasting would.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn set_link(&mut self, link: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.link.update(cx, |input, cx| {
            input.set_value(link.to_string(), window, cx)
        });
    }

    fn link_text(&self, cx: &App) -> String {
        self.link.read(cx).value().trim().to_string()
    }

    fn offer(&self, cx: &App) -> Option<Result<PairingOffer, String>> {
        let text = self.link_text(cx);
        if text.is_empty() {
            return None;
        }
        Some(
            PairingOffer::parse(&text, unix_now()).map_err(|err| match err {
                remote_protocol::Error::Expired => {
                    "This link has expired. Make a new one on the other computer.".to_string()
                }
                _ if !text.starts_with("girard-pair:") => {
                    "That isn't a Girard pairing link.".to_string()
                }
                _ => "This link is damaged. Copy it again.".to_string(),
            }),
        )
    }

    pub fn connect(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.offer(cx), Some(Ok(_))) {
            return;
        }
        let link = self.link_text(cx);
        let mut name = self.name.read(cx).value().trim().to_string();
        if name.is_empty() {
            name = crate::remote::host::host_info().name;
        }
        self.computers.update(cx, |c, cx| c.pair(&link, name, cx));
    }

    fn header(icon: Lucide, title: String, ok: bool, theme: &Theme, cx: &App) -> AnyElement {
        let brand = crate::design::brand(cx);
        let (fill, ink) = if ok {
            (theme.success.opacity(0.12), theme.success)
        } else {
            (brand.accent_soft, brand.accent_text)
        };
        h_flex()
            .gap_2p5()
            .pr_8()
            .child(
                crate::design::tile(fill, Icon::new(icon).xsmall().text_color(ink))
                    .rounded(theme.radius),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_base()
                    .font_semibold()
                    .child(title),
            )
            .into_any_element()
    }

    fn render_form(
        &self,
        error: Option<String>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let offer = self.offer(cx);
        let ready = matches!(offer, Some(Ok(_)));
        let parsed = match offer {
            None => None,
            Some(Ok(offer)) => {
                let left = (offer.expires_at - unix_now()).max(0);
                Some(
                    v_flex()
                        .gap_1p5()
                        .px_3()
                        .py_2()
                        .rounded(px(9.))
                        .bg(theme.secondary)
                        .text_xs()
                        .child(row("Relay", offer.relay.clone(), true, theme))
                        .child(row(
                            "Expires",
                            format!("in {}:{:02}", left / 60, left % 60),
                            false,
                            theme,
                        ))
                        .into_any_element(),
                )
            }
            Some(Err(why)) => Some(banner(why, theme)),
        };
        let mut children = vec![
            Self::header(
                Lucide::Monitor,
                "Add a remote computer".into(),
                false,
                theme,
                cx,
            ),
            muted(
                "On the other computer, open Settings › Remote access › Pair a device, choose \
                 Copy link, and paste it here.",
                theme,
            ),
            crate::form::field("Pairing link", None, Input::new(&self.link), theme)
                .into_any_element(),
        ];
        children.extend(parsed);
        children.push(
            crate::form::field(
                "Call this computer",
                Some("The other computer shows this name when it asks you to approve."),
                Input::new(&self.name),
                theme,
            )
            .into_any_element(),
        );
        children.extend(error.map(|e| banner(e, theme)));
        children.push(
            h_flex()
                .gap_2()
                .justify_end()
                .child(
                    crate::design::button("remote-add-cancel")
                        .label("Cancel")
                        .ghost()
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                )
                .child(
                    crate::design::button("remote-add-connect")
                        .label("Connect")
                        .primary()
                        .disabled(!ready)
                        .on_click(cx.listener(|this, _, _, cx| this.connect(cx))),
                )
                .into_any_element(),
        );
        children
    }

    fn render_waiting(
        &self,
        code: Option<&str>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let brand = crate::design::brand(cx);
        let mut children = vec![Self::header(
            Lucide::Monitor,
            "Approve on the other computer".into(),
            false,
            theme,
            cx,
        )];
        match code {
            Some(code) => {
                let (a, b) = code.split_at(code.len().min(3));
                children.push(muted(
                    "It now shows this computer’s name and a code. Approve it there only if the \
                     code matches this one.",
                    theme,
                ));
                children.push(
                    h_flex()
                        .id("remote-add-code")
                        .justify_center()
                        .gap_4()
                        .py_1()
                        .text_size(px(34.))
                        .font_medium()
                        .font_family(theme.mono_font_family.clone())
                        .child(a.to_string())
                        .child(b.to_string())
                        .into_any_element(),
                );
            }
            None => children.push(muted("Connecting…", theme)),
        }
        children.push(
            h_flex()
                .justify_center()
                .gap_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(
                    Icon::new(Lucide::LoaderCircle)
                        .xsmall()
                        .text_color(brand.accent),
                )
                .child(if code.is_some() {
                    "Waiting for approval"
                } else {
                    "Reaching it through the relay"
                })
                .into_any_element(),
        );
        children.push(
            h_flex()
                .justify_end()
                .child(
                    crate::design::button("remote-add-cancel")
                        .label("Cancel")
                        .ghost()
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                )
                .into_any_element(),
        );
        children
    }

    fn render_paired(
        &self,
        host_id: &str,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let computers = self.computers.read(cx);
        let Some(computer) = computers.computer(host_id) else {
            return Vec::new();
        };
        let name = computer.host.name.clone();
        let detail = describe_platform(&computer.host.platform, &computer.host.version);
        let full = computer.host.role == Role::Full;
        vec![
            Self::header(Lucide::Check, format!("{name} is paired"), true, theme, cx),
            h_flex()
                .gap_3()
                .px_3()
                .py_2p5()
                .rounded(px(9.))
                .border_1()
                .border_color(theme.border)
                .child(
                    Icon::new(Lucide::Monitor)
                        .small()
                        .text_color(theme.muted_foreground),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(div().text_sm().font_medium().child(name.clone()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(detail),
                        ),
                )
                .child(
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded(theme.radius)
                        .bg(theme.secondary)
                        .text_xs()
                        .font_semibold()
                        .child(if full { "Full control" } else { "Only watch" }),
                )
                .into_any_element(),
            muted(
                if full {
                    "You can see its sessions, answer cards, send messages and stop turns. Its \
                     owner can change that or remove this computer in its Settings › Remote \
                     access."
                } else {
                    "You can see its sessions and transcripts, and change nothing. Its owner can \
                     change that in its Settings › Remote access."
                },
                theme,
            ),
            h_flex()
                .justify_end()
                .child(
                    crate::design::button("remote-add-done")
                        .label("Done")
                        .primary()
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                )
                .into_any_element(),
        ]
    }
}

impl Render for AddComputerDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let state = self.computers.read(cx).pairing().cloned();
        let children = match state {
            None => self.render_form(None, &theme, cx),
            Some(PairState::Failed(why)) => self.render_form(Some(why), &theme, cx),
            Some(PairState::Connecting) => self.render_waiting(None, &theme, cx),
            Some(PairState::Code(code)) => self.render_waiting(Some(&code), &theme, cx),
            Some(PairState::Paired { host_id }) => self.render_paired(&host_id, &theme, cx),
        };
        // Each step ends with its buttons, which stay in view below the
        // rest when the window is short; the rest scrolls.
        let mut children = children;
        let buttons = children.pop();
        v_flex()
            .id("remote-add-dialog")
            .flex_1()
            .min_h_0()
            .gap_4()
            .child(
                v_flex()
                    .id("remote-add-steps")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap_4()
                    .children(children),
            )
            .children(buttons.map(|b| div().flex_shrink_0().child(b)))
    }
}

/// "Linux · Girard 0.1.38".
pub fn describe_platform(platform: &str, version: &str) -> String {
    let os = match platform {
        "macos" => "macOS",
        "linux" => "Linux",
        "windows" => "Windows",
        "ios" => "iOS",
        "" => "",
        other => other,
    };
    match (os.is_empty(), version.is_empty()) {
        (false, false) => format!("{os} · Girard {version}"),
        (false, true) => os.to_string(),
        (true, false) => format!("Girard {version}"),
        (true, true) => String::new(),
    }
}

fn row(label: &'static str, value: String, mono: bool, theme: &Theme) -> Div {
    h_flex()
        .gap_2()
        .child(
            div()
                .w(px(56.))
                .flex_shrink_0()
                .text_color(theme.muted_foreground)
                .child(label),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .when(mono, |d| d.font_family(theme.mono_font_family.clone()))
                .child(value),
        )
}

fn muted(text: &'static str, theme: &Theme) -> AnyElement {
    div()
        .text_sm()
        .text_color(theme.muted_foreground)
        .child(text)
        .into_any_element()
}

fn banner(text: String, theme: &Theme) -> AnyElement {
    h_flex()
        .gap_2()
        .items_start()
        .px_3()
        .py_2()
        .rounded(px(9.))
        .bg(theme.danger.opacity(0.12))
        .text_color(theme.danger)
        .text_sm()
        .child(Icon::new(Lucide::CircleX).xsmall().mt_0p5())
        .child(div().flex_1().min_w_0().child(text))
        .into_any_element()
}
