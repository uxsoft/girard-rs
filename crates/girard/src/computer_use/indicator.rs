//! Where a running computer use session shows: a strip in its chat, a mark
//! on its sidebar row, a pill above every other window, and desktop
//! notifications as it starts and ends. Clicking or typing in any of
//! Girard's windows stops it.

use crate::design::px;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, button::ButtonVariants as _, h_flex,
};
use std::cell::Cell;

use gpui_kit::*;

use super::{ComputerUse, ComputerUseEvent, EndReason, hub};
use crate::design;

/// The pill's window. Windows open asynchronously, so a close can come
/// while one is still opening: each opening has a number, and only the
/// latest may stay.
#[derive(Default)]
enum Pill {
    #[default]
    Closed,
    Opening(u64),
    Open(AnyWindowHandle),
}
impl Global for Pill {}

pub fn pill_size() -> Size<Pixels> {
    size(px(380.), px(44.))
}

/// Shows the pill and the notifications as sessions start and end.
pub fn init(cx: &mut App) {
    let hub = hub(cx);
    cx.subscribe(&hub, |hub, event: &ComputerUseEvent, cx| match event {
        ComputerUseEvent::Started { .. } => {
            if let Some(active) = hub.read(cx).active() {
                notify(
                    &active.session_id,
                    "Girard is using your computer".into(),
                    format!(
                        "\"{}\" controls {}. Click Stop in Girard to take over.",
                        active.session_title,
                        active.scope_label()
                    ),
                    cx,
                );
            }
            open_pill(cx);
        }
        ComputerUseEvent::Ended {
            session_id,
            title,
            reason,
        } => {
            notify(
                session_id,
                "Girard stopped using your computer".into(),
                format!("\"{title}\": {}.", reason.label()),
                cx,
            );
            close_pill(cx);
        }
    })
    .detach();
}

/// A safety notice: shown even while notifications are off or Girard has focus.
fn notify(session_id: &str, title: String, body: String, cx: &App) {
    crate::notifications::show(session_id, title, body, cx);
}

thread_local! {
    /// A mouse-down while a session ran, whose mouse-up the guard judges.
    static PRESSED: Cell<bool> = const { Cell::new(false) };
    /// That mouse-down landed on an [`exempt`] element.
    static EXEMPT: Cell<bool> = const { Cell::new(false) };
}

fn running(cx: &App) -> Option<Entity<ComputerUse>> {
    crate::hub::try_get::<ComputerUse>(cx).filter(|hub| hub.read(cx).active().is_some())
}

/// Ends the running session because the user typed in Girard; the key does
/// nothing else.
fn stop_on_key(cx: &mut App) {
    if let Some(hub) = running(cx) {
        hub.update(cx, |hub, cx| hub.end(EndReason::GirardInput, cx));
        cx.stop_propagation();
    }
}

/// Makes `root`, a window's root element, stop computer use on any click or
/// key while a session runs, so you take over by touching Girard, and an
/// agent clicking Girard's own buttons only stops itself.
///
/// Whether a press lands on an [`exempt`] element is known only once the
/// elements under the pointer have seen the mouse-down, so the guard judges
/// the mouse-up, which completes clicks: unless the press was exempt, it
/// ends the session and swallows the mouse-up, so the click does nothing.
pub fn guard<E: InteractiveElement>(root: E) -> E {
    root.capture_any_mouse_down(|_, _, cx| {
        PRESSED.set(running(cx).is_some());
        EXEMPT.set(false);
    })
    .capture_any_mouse_up(|_, _, cx| {
        if !PRESSED.replace(false) || EXEMPT.replace(false) {
            return;
        }
        if let Some(hub) = running(cx) {
            hub.update(cx, |hub, cx| hub.end(EndReason::GirardInput, cx));
        }
        cx.stop_propagation();
    })
    .capture_key_down(|_, _, cx| stop_on_key(cx))
}

/// Lets clicks on `element` through the [`guard`] without ending the
/// session: the Stop buttons, which end it themselves as stopped by you, and
/// the access card's answers, which only you can give (Girard's windows are
/// out of the agent's reach wherever it asks for more apps).
pub fn exempt<E: InteractiveElement>(element: E) -> E {
    element.capture_any_mouse_down(|_, _, _| EXEMPT.set(true))
}

fn open_pill(cx: &mut App) {
    static OPENINGS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if !matches!(cx.try_global::<Pill>(), None | Some(Pill::Closed)) {
        return;
    }
    let opening = OPENINGS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    cx.set_global(Pill::Opening(opening));
    let bounds = pill_bounds(cx);
    let options = move |kind| WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        focus: false,
        show: true,
        kind,
        is_movable: true,
        is_resizable: false,
        is_minimizable: false,
        app_id: Some(crate::APP_ID.into()),
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    // Without gpui-component's root (`gpui_kit::open_window`), which fills
    // the window with the theme's background around the pill's round ends.
    let open = move |kind, cx: &mut App| cx.open_window(options(kind), pill_view);
    // Above every window: a layer-shell overlay on Wayland where the
    // compositor has one, a pop-up window elsewhere.
    #[cfg(target_os = "linux")]
    let (kind, fallback) = if super::desktop::Kind::current() == super::desktop::Kind::Wayland {
        use gpui_kit::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
        let layer = WindowKind::LayerShell(LayerShellOptions {
            namespace: "girard-computer-use".into(),
            layer: Layer::Overlay,
            anchor: Anchor::TOP,
            exclusive_zone: None,
            exclusive_edge: None,
            margin: Some((px(12.), px(0.), px(0.), px(0.))),
            keyboard_interactivity: KeyboardInteractivity::None,
        });
        (layer, Some(WindowKind::PopUp))
    } else {
        (WindowKind::PopUp, None)
    };
    #[cfg(not(target_os = "linux"))]
    let (kind, fallback) = (WindowKind::PopUp, None::<WindowKind>);
    let first = open(kind, cx);
    cx.spawn(async move |cx| {
        let opened = match (first.await, fallback) {
            (Err(_), Some(kind)) => cx.update(|cx| open(kind, cx)).await,
            (opened, _) => opened,
        };
        cx.update(|cx| match opened {
            Ok(window) => {
                let window = AnyWindowHandle::from(window);
                if !matches!(cx.try_global::<Pill>(), Some(Pill::Opening(o)) if *o == opening) {
                    // Closed, or opened again, while this one opened.
                    window
                        .update(cx, |_, window, _| window.remove_window())
                        .ok();
                    return;
                }
                #[cfg(target_os = "macos")]
                window
                    .update(cx, |_, window, _| strip_window_chrome(window))
                    .ok();
                cx.set_global(Pill::Open(window))
            }
            Err(e) => {
                if matches!(cx.try_global::<Pill>(), Some(Pill::Opening(o)) if *o == opening) {
                    cx.set_global(Pill::Closed);
                }
                tracing::warn!("computer use pill: {e:#}")
            }
        })
    })
    .detach();
}

/// The pill's window content.
pub fn pill_view(window: &mut Window, cx: &mut App) -> Entity<PillView> {
    crate::design::follow_system_appearance(window);
    let hub = hub(cx);
    cx.new(|cx| PillView {
        _hub: cx.observe(&hub, |_, _, cx| cx.notify()),
    })
}

fn close_pill(cx: &mut App) {
    let open = match cx.try_global::<Pill>() {
        Some(Pill::Open(window)) => Some(*window),
        _ => None,
    };
    cx.set_global(Pill::Closed);
    if let Some(window) = open {
        window
            .update(cx, |_, window, _| window.remove_window())
            .ok();
    }
}

/// Takes macOS's frame and shadow off the pill's window, whose rounded
/// rectangle wouldn't follow the pill's round ends: GPUI opens a pop-up
/// without a titlebar as a titled panel.
#[cfg(target_os = "macos")]
fn strip_window_chrome(window: &Window) {
    use objc2_app_kit::{NSView, NSWindowStyleMask};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // SAFETY: GPUI's handle is the window's content view, alive while the
    // window is, and this runs on the main thread inside its update.
    let view: &NSView = unsafe { handle.ns_view.cast().as_ref() };
    let Some(ns_window) = view.window() else {
        return;
    };
    ns_window.setStyleMask(NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel);
    ns_window.setHasShadow(false);
}

/// Top centre of the primary display.
fn pill_bounds(cx: &App) -> Bounds<Pixels> {
    let display = cx.primary_display();
    match display {
        Some(display) => {
            let screen = display.bounds();
            Bounds {
                origin: point(
                    screen.origin.x + (screen.size.width - pill_size().width) / 2.,
                    screen.origin.y + px(12.),
                ),
                size: pill_size(),
            }
        }
        None => Bounds {
            origin: point(px(0.), px(0.)),
            size: pill_size(),
        },
    }
}

/// The pill's content.
pub struct PillView {
    _hub: Subscription,
}

impl Render for PillView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hub = hub(cx);
        let title = hub
            .read(cx)
            .active()
            .map(|a| a.session_title.clone())
            .unwrap_or_default();
        pill(title, cx)
    }
}

/// The pill, apart from its window, for previews.
pub fn pill(title: String, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    let brand = design::brand(cx);
    let title = if title.trim().is_empty() {
        "An agent".to_string()
    } else {
        format!("\"{}\"", crate::text::excerpt(&title, 40))
    };
    guard(
        h_flex()
            .id("computer-use-pill")
            .size_full()
            // Its window has no gpui-component root to give it the theme's.
            .font_family(theme.font_family.clone())
            .gap_2()
            .pl_3()
            .pr_1p5()
            .rounded_full()
            .border_1()
            .border_color(brand.accent.opacity(0.6))
            .bg(theme.background)
            .text_color(theme.foreground)
            .shadow_md()
            .child(div().size(px(8.)).rounded_full().bg(brand.accent))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .truncate()
                    .child(format!("{title} is using your computer")),
            )
            .child(
                exempt(div()).child(
                    design::button("computer-use-pill-stop")
                        .label("Stop")
                        .small()
                        .primary()
                        .on_click(|_, _, cx| {
                            let hub = hub(cx);
                            hub.update(cx, |hub, cx| hub.end(EndReason::UserStopped, cx));
                        }),
                ),
            ),
    )
}

/// The strip under the header of the session using the computer.
pub fn strip(session_id: &str, cx: &App) -> Option<AnyElement> {
    let hub = crate::hub::try_get::<ComputerUse>(cx)?;
    let active = hub
        .read(cx)
        .active()
        .filter(|a| a.session_id == session_id)?;
    let scope = active.scope_label();
    let since = active.started_at.format("%H:%M").to_string();
    Some(strip_view(&scope, &since, cx).into_any_element())
}

/// The strip's content, for previews.
pub fn strip_view(scope: &str, since: &str, cx: &App) -> Div {
    let theme = cx.theme();
    let brand = design::brand(cx);
    h_flex()
        .w_full()
        .h(px(design::TOOLBAR_HEIGHT))
        .flex_shrink_0()
        .px_3()
        .gap_2()
        .bg(theme.background)
        .border_b_1()
        .border_color(theme.border)
        .child(design::icon_tile(Lucide::Monitor, &brand))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_sm()
                .text_color(brand.accent_text)
                .child(
                    div()
                        .font_semibold()
                        .child(format!("Using your computer · {scope}")),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!("since {since}")),
        )
        .child(
            exempt(div()).child(
                design::band_button("computer-use-strip-stop", cx)
                    .label("Stop")
                    .on_click(|_, _, cx| {
                        let hub = hub(cx);
                        hub.update(cx, |hub, cx| hub.end(EndReason::UserStopped, cx));
                    }),
            ),
        )
}

/// The mark on the sidebar row of the session using the computer.
pub fn sidebar_mark(session_id: &str, cx: &App) -> Option<AnyElement> {
    let hub = crate::hub::try_get::<ComputerUse>(cx)?;
    hub.read(cx).is_active_for(session_id).then(|| {
        mark(
            SharedString::from(format!("computer-use-mark-{session_id}")),
            cx,
        )
        .into_any_element()
    })
}

fn mark(id: SharedString, cx: &App) -> impl IntoElement {
    let brand = design::brand(cx);
    exempt(div().id(id))
        .flex_shrink_0()
        .child(Icon::new(Lucide::Monitor).xsmall().text_color(brand.accent))
        .tooltip(|window, cx| {
            gpui_kit::component::tooltip::Tooltip::new("Using your computer — click to stop")
                .build(window, cx)
        })
        .on_click(|_, _, cx| {
            let hub = hub(cx);
            hub.update(cx, |hub, cx| hub.end(EndReason::UserStopped, cx));
        })
}

/// Whether `session_id` is using the computer, for its header.
pub fn is_using(session_id: &str, cx: &App) -> bool {
    crate::hub::try_get::<ComputerUse>(cx).is_some_and(|hub| hub.read(cx).is_active_for(session_id))
}
