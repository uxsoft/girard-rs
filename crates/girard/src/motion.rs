//! Girard's motion (see DESIGN.md, "Motion"): short one-shot transitions on
//! gpui-base's motion toolkit, timed by the theme's motion tokens. Nothing
//! here loops, and all of it snaps when the system asks for reduced motion.
//!
//! An animation frame redraws its view and every view above it, so keep each
//! one short. Two GPUI traits shape the helpers:
//! - A `.cached(..)` view replays its last paint while its bounds hold, and the
//!   parent's opacity isn't part of what it checks: fading a cached view's
//!   parent freezes it at the first frame's opacity. Fade over one with
//!   [`surface_fade`] instead. Moving or resizing one is fine.
//! - Element state goes when an element misses a frame, so a list row that
//!   scrolls away forgets its keyed state. Things that arrive keep their
//!   [`Instant`] in the model and use [`arrival`].

use std::time::{Duration, Instant};

use gpui_kit::base::animation::{Lerp as _, ease_out_cubic};
use gpui_kit::base::motion::{MotionReveal, Transition, transition};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// How far an arriving element rises into place.
pub const RISE: f32 = 4.;
/// How long an element that only exists while open takes to fade in, as
/// gpui-kit's dropdowns do.
const ENTER: Duration = Duration::from_millis(150);
/// The theme's normal duration, for when there's no theme.
const SETTLE: Duration = Duration::from_millis(180);

/// Hover fills and view switches: the theme's fast duration.
pub fn fast(cx: &App) -> Transition {
    let tokens = cx.theme().motion_tokens();
    Transition::new(tokens.duration_fast).easing(tokens.easing_move.clone())
}

/// Panels, disclosures and arrivals: the theme's normal duration.
pub fn normal(cx: &App) -> Transition {
    let tokens = cx.theme().motion_tokens();
    Transition::new(tokens.duration_normal).easing(tokens.easing_move.clone())
}

/// A transition that lands at once, for values that follow the pointer.
pub fn snap() -> Transition {
    Transition::new(Duration::ZERO)
}

/// Goes from 0 toward 1 while `on`, and back. The first value is taken as is,
/// so nothing moves on first render.
pub fn progress(
    id: impl Into<ElementId>,
    on: bool,
    policy: Transition,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    let target: f32 = if on { 1. } else { 0. };
    transition(id.into(), target, policy, window, cx)
}

/// Unfolds `child` to its height while `open`, fading it in, and folds it
/// away again before dropping it. A child that was open when first drawn,
/// such as a row scrolled back into view, shows at once.
pub fn reveal(
    id: impl Into<ElementId>,
    open: bool,
    window: &mut Window,
    cx: &mut App,
    child: impl FnOnce(&mut Window, &mut App) -> AnyElement,
) -> Option<AnyElement> {
    let id = id.into();
    let t = progress(id.clone(), open, normal(cx), window, cx);
    if !open && t <= 0. {
        return None;
    }
    let child = child(window, cx);
    Some(unfold(id, t, child))
}

/// Shows `child` unfolded `t` of the way to its height, faded as far. For
/// rows that unfold together by one [`progress`].
pub fn unfold(id: impl Into<ElementId>, t: f32, child: AnyElement) -> AnyElement {
    let id = id.into();
    // Settled, it skips the measuring; the same id keeps the child's
    // element state where it was.
    if t >= 1. {
        return div().id(id).child(child).into_any_element();
    }
    let faded = div().opacity(t).child(child).into_any_element();
    MotionReveal::new(id, t, faded).into_any_element()
}

/// How far a disclosure chevron has turned: rotate a right-pointing chevron
/// by a quarter of this.
pub fn turn(id: impl Into<ElementId>, open: bool, window: &mut Window, cx: &mut App) -> f32 {
    let id: ElementId = (id.into(), "turn").into();
    progress(id, open, normal(cx), window, cx)
}

/// A right-pointing chevron that turns down as its disclosure opens.
pub fn chevron(
    id: impl Into<ElementId>,
    open: bool,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::component::Icon {
    let t = turn(id, open, window, cx);
    gpui_kit::component::Icon::new(gpui_kit::component::IconName::ChevronRight)
        .rotate(percentage(0.25 * t))
}

/// Now, on the clock [`arrival`] reads.
pub fn now(cx: &App) -> Instant {
    cx.background_executor().now()
}

/// How far into its arrival something that appeared at `born` is, from 0 to
/// 1 once settled. Asks for frames until then.
pub fn arrival(born: Instant, window: &mut Window, cx: &App) -> f32 {
    if cx.reduce_motion() {
        return 1.;
    }
    let tokens = cx.theme().motion_tokens();
    let elapsed = now(cx).saturating_duration_since(born);
    if elapsed >= tokens.duration_normal {
        return 1.;
    }
    window.request_animation_frame();
    tokens
        .easing_enter
        .sample(elapsed.as_secs_f32() / tokens.duration_normal.as_secs_f32())
}

/// Whether something born at `born` has finished arriving. Models ask this
/// too, so it doesn't need a theme.
pub fn settled(born: Instant, cx: &App) -> bool {
    let normal = cx
        .try_global::<gpui_kit::component::Theme>()
        .map_or(SETTLE, |theme| theme.motion_tokens().duration_normal);
    now(cx).saturating_duration_since(born) >= normal
}

/// Fades `el` in and lifts it the last [`RISE`] into place, `t` being its
/// [`arrival`].
pub fn arrive<E: Styled>(el: E, t: f32) -> E {
    if t >= 1. {
        return el;
    }
    el.relative().top(px(RISE * (1. - t))).opacity(t)
}

/// Fades in an element that only exists while open, such as a search bar or
/// a popup. Each time it reappears it fades in again.
pub fn enter<E: IntoElement + Styled + 'static>(
    el: E,
    id: impl Into<ElementId>,
) -> AnimationElement<E> {
    el.with_animation(
        id,
        Animation::new(ENTER).with_easing(ease_out_cubic),
        |el, t| el.opacity(t),
    )
}

/// An overlay in `surface` that fades away, revealing what's under it; a new
/// `id` plays it again. Stack it over a cached view to fade one in.
pub fn surface_fade(id: impl Into<ElementId>, surface: Hsla, cx: &App) -> AnyElement {
    let tokens = cx.theme().motion_tokens();
    let easing = tokens.easing_move.clone();
    div()
        .absolute()
        .inset_0()
        .bg(surface)
        .with_animation(
            id,
            Animation::new(tokens.duration_fast).with_easing(move |t| easing.sample(t)),
            |el, t| el.opacity(1. - t),
        )
        .into_any_element()
}

/// Gives `el` a background that fades from `rest` (none when `None`) to
/// `hover` while the pointer is over it, in place of `.hover(|s| s.bg(..))`.
/// It takes the element's hover listener.
pub fn hover_fill(
    el: Stateful<Div>,
    id: impl Into<ElementId>,
    rest: Option<Hsla>,
    hover: Hsla,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let id = id.into();
    let hovered = window.use_keyed_state((id.clone(), "hovered"), cx, |_, _| false);
    let on = *hovered.read(cx);
    let t = progress((id, "hover"), on, fast(cx), window, cx);
    let fill = match rest {
        Some(rest) => rest.lerp(&hover, t),
        None => hover.opacity(t),
    };
    el.when(rest.is_some() || t > 0., |el| el.bg(fill))
        .on_hover(move |over, _, cx| {
            hovered.update(cx, |state, cx| {
                if *state != *over {
                    *state = *over;
                    cx.notify();
                }
            })
        })
}

#[cfg(test)]
mod tests {
    use super::{arrival, normal, now, progress, settled};
    use gpui_kit::component::ActiveTheme as _;
    use gpui_kit::{
        Context, Entity, IntoElement, Render, Styled as _, TestAppContext, VisualTestContext,
        Window, div,
    };
    use std::time::{Duration, Instant};

    struct Probe {
        on: bool,
        last: f32,
        born: Option<Instant>,
        arrived: f32,
    }

    impl Render for Probe {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.last = progress("probe", self.on, normal(cx), window, cx);
            if let Some(born) = self.born {
                self.arrived = arrival(born, window, cx);
            }
            div().size_full()
        }
    }

    fn probe(cx: &mut TestAppContext) -> (Entity<Probe>, &mut VisualTestContext) {
        cx.update(gpui_kit::init);
        cx.add_window_view(|_, _| Probe {
            on: false,
            last: -1.,
            born: None,
            arrived: -1.,
        })
    }

    /// Draws the probe again, as the next animation frame would.
    fn redraw(view: &Entity<Probe>, cx: &mut VisualTestContext) {
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn progress_takes_its_first_value_then_eases_toward_the_next(cx: &mut TestAppContext) {
        let (view, cx) = probe(cx);
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |p, _| p.last), 0.);

        view.update(cx, |p, cx| {
            p.on = true;
            cx.notify();
        });
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(60));
        redraw(&view, cx);
        let mid = view.read_with(cx, |p, _| p.last);
        assert!(mid > 0. && mid < 1., "mid-way at {mid}");

        cx.executor().advance_clock(Duration::from_millis(400));
        redraw(&view, cx);
        assert_eq!(view.read_with(cx, |p, _| p.last), 1.);
    }

    #[gpui_kit::test]
    fn reduced_motion_lands_at_once(cx: &mut TestAppContext) {
        let (view, cx) = probe(cx);
        cx.update(|_, cx| cx.set_reduce_motion(true));
        cx.run_until_parked();
        view.update(cx, |p, cx| {
            p.on = true;
            p.born = Some(now(cx));
            cx.notify();
        });
        cx.run_until_parked();
        view.read_with(cx, |p, _| {
            assert_eq!(p.last, 1.);
            assert_eq!(p.arrived, 1.);
        });
    }

    #[gpui_kit::test]
    fn arrival_settles_after_the_normal_duration(cx: &mut TestAppContext) {
        let (view, cx) = probe(cx);
        view.update(cx, |p, cx| {
            p.born = Some(now(cx));
            cx.notify();
        });
        cx.run_until_parked();
        let start = view.read_with(cx, |p, _| p.arrived);
        assert!(start < 1., "just born at {start}");

        let normal = cx.update(|_, cx| cx.theme().motion_tokens().duration_normal);
        cx.executor().advance_clock(normal);
        redraw(&view, cx);
        view.read_with(cx, |p, cx| {
            assert_eq!(p.arrived, 1.);
            assert!(settled(p.born.unwrap(), cx));
        });
    }
}
