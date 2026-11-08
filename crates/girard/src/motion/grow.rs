//! [`Grow`]: an element that opens to its height and, with `glide`, eases to
//! each new height rather than stepping. Disclosures unfold with it, and
//! transcript rows open and glide with it as they arrive and stream.

use std::time::{Duration, Instant};

use gpui_kit::*;

/// Lays `child` out at `open` of its height, clipped, and, with `glide`,
/// eases to the height it grows to over the theme's normal duration.
///
/// The child is laid out in place, in a block that doesn't shrink it, so its
/// height is known from the one layout the frame does. While the block's
/// height is set (opening, or able to glide), it's set from the height the
/// last frame measured; otherwise it's just the child's.
pub struct Grow {
    id: ElementId,
    open: f32,
    glide: bool,
    child: AnyElement,
}

impl Grow {
    pub fn new(id: impl Into<ElementId>, child: impl IntoElement) -> Self {
        Self {
            id: id.into(),
            open: 1.,
            glide: false,
            child: child.into_any_element(),
        }
    }

    /// How far it has opened, from 0 to 1.
    pub fn open(mut self, open: f32) -> Self {
        self.open = open.clamp(0., 1.);
        self
    }

    /// Whether growing eases rather than lands at once.
    pub fn glide(mut self, glide: bool) -> Self {
        self.glide = glide;
        self
    }
}

/// The glide's timing: the theme's normal duration on its move curve.
fn timing(cx: &App) -> (Duration, impl Fn(f32) -> f32 + use<>) {
    let tokens = super::tokens(cx);
    let easing = tokens.easing_move.clone();
    (tokens.duration_normal, move |t| easing.sample(t))
}

/// What a [`Grow`] measured and the glide under way, kept apart from GPUI
/// so the arithmetic is testable.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct GlideState {
    natural: Option<Pixels>,
    width: Option<Pixels>,
    /// The height the glide set out from, and when.
    glide: Option<(Pixels, Instant)>,
}

impl GlideState {
    /// Takes the child's `natural` height at `width`. Growing at the same
    /// width glides from what's shown at `now` when `may_glide`; anything
    /// else, shrinking or a new width, lands at once. Returns whether the
    /// measurement changed.
    pub(crate) fn measured(
        &mut self,
        natural: Pixels,
        width: Pixels,
        may_glide: bool,
        now: Instant,
        duration: Duration,
        ease: &dyn Fn(f32) -> f32,
    ) -> bool {
        if self.natural == Some(natural) && self.width == Some(width) {
            return false;
        }
        let grew = may_glide
            && self.width == Some(width)
            && self.natural.is_some_and(|before| natural > before);
        self.glide = grew
            .then(|| self.shown(now, duration, ease).map(|from| (from, now)))
            .flatten();
        self.natural = Some(natural);
        self.width = Some(width);
        true
    }

    /// The height to lay out at `now`, once measured.
    pub(crate) fn shown(
        &self,
        now: Instant,
        duration: Duration,
        ease: &dyn Fn(f32) -> f32,
    ) -> Option<Pixels> {
        let natural = self.natural?;
        let Some((from, started)) = self.glide else {
            return Some(natural);
        };
        let elapsed = now.saturating_duration_since(started);
        if elapsed >= duration {
            return Some(natural);
        }
        let t = ease(elapsed.as_secs_f32() / duration.as_secs_f32());
        Some(from + (natural - from) * t)
    }

    /// Whether a glide is still under way at `now`.
    pub(crate) fn gliding(&self, now: Instant, duration: Duration) -> bool {
        self.glide
            .is_some_and(|(_, started)| now.saturating_duration_since(started) < duration)
    }
}

impl IntoElement for Grow {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for Grow {
    /// The child's layout, and whether the block's height was set.
    type RequestLayoutState = (LayoutId, bool);
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let (duration, ease) = timing(cx);
        let now = super::now(cx);
        let (shown, gliding) = window.with_element_state(
            global_id.expect("Grow has an id"),
            |state: Option<GlideState>, _| {
                let state = state.unwrap_or_default();
                let shown = state.shown(now, duration, &ease);
                ((shown, state.gliding(now, duration)), state)
            },
        );
        let mut style = Style {
            display: Display::Block,
            ..Style::default()
        };
        style.size.width = relative(1.).into();
        // A block the child overflows rather than shrinks to fit.
        let set = self.open < 1. || self.glide || gliding;
        let height = match shown {
            _ if !set => None,
            // Not measured yet: open, it takes the child's height at once.
            None if self.open >= 1. => None,
            None => Some(px(0.)),
            Some(height) => Some(height * self.open),
        };
        if let Some(height) = height {
            style.size.height = height.into();
        }
        let child = self.child.request_layout(window, cx);
        let layout = window.request_layout(style, [child], cx);
        (layout, (child, height.is_some()))
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (child, set): &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let natural = window.layout_bounds(*child).size.height;
        let (duration, ease) = timing(cx);
        let now = super::now(cx);
        let may_glide = self.glide && !cx.reduce_motion();
        let moving = window.with_element_state(
            global_id.expect("Grow has an id"),
            |state: Option<GlideState>, _| {
                let mut state = state.unwrap_or_default();
                let changed =
                    state.measured(natural, bounds.size.width, may_glide, now, duration, &ease);
                // A set height lags a frame behind what it measured.
                ((changed && *set) || state.gliding(now, duration), state)
            },
        );
        if moving {
            window.request_animation_frame();
        }
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            self.child.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            self.child.paint(window, cx);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{GlideState, Grow};
    use gpui_kit::{
        Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, TestAppContext,
        VisualTestContext, Window, div, prelude::*, px,
    };
    use std::time::{Duration, Instant};

    const NORMAL: Duration = Duration::from_millis(180);
    const LINEAR: &dyn Fn(f32) -> f32 = &|t| t;

    fn measured(state: &mut GlideState, height: f32, width: f32, now: Instant) -> bool {
        state.measured(px(height), px(width), true, now, NORMAL, LINEAR)
    }

    fn shown(state: &GlideState, now: Instant) -> f32 {
        state.shown(now, NORMAL, LINEAR).unwrap().as_f32()
    }

    #[test]
    fn the_first_measure_is_taken_as_is() {
        let now = Instant::now();
        let mut state = GlideState::default();
        assert_eq!(state.shown(now, NORMAL, LINEAR), None);
        assert!(measured(&mut state, 100., 400., now));
        assert_eq!(shown(&state, now), 100.);
        assert!(!state.gliding(now, NORMAL));
        assert!(!measured(&mut state, 100., 400., now), "nothing changed");
    }

    #[test]
    fn growing_eases_from_what_shows_and_lands() {
        let start = Instant::now();
        let mut state = GlideState::default();
        measured(&mut state, 100., 400., start);
        measured(&mut state, 200., 400., start);
        assert_eq!(shown(&state, start), 100.);
        assert_eq!(shown(&state, start + NORMAL / 2), 150.);
        assert!(state.gliding(start + NORMAL / 2, NORMAL));
        assert_eq!(shown(&state, start + NORMAL), 200.);
        assert!(!state.gliding(start + NORMAL, NORMAL));
    }

    #[test]
    fn growing_again_mid_glide_starts_from_where_it_is() {
        let start = Instant::now();
        let mut state = GlideState::default();
        measured(&mut state, 100., 400., start);
        measured(&mut state, 200., 400., start);
        let mid = start + NORMAL / 2;
        measured(&mut state, 300., 400., mid);
        assert_eq!(shown(&state, mid), 150.);
        assert_eq!(shown(&state, mid + NORMAL / 2), 225.);
        assert_eq!(shown(&state, mid + NORMAL), 300.);
    }

    #[test]
    fn shrinking_a_new_width_or_no_glide_lands_at_once() {
        let now = Instant::now();
        let mut state = GlideState::default();
        measured(&mut state, 200., 400., now);
        measured(&mut state, 120., 400., now);
        assert_eq!(shown(&state, now), 120., "shrinking");
        measured(&mut state, 240., 300., now);
        assert_eq!(shown(&state, now), 240., "a new width");
        state.measured(px(300.), px(300.), false, now, NORMAL, LINEAR);
        assert_eq!(shown(&state, now), 300., "not gliding");
    }

    struct Probe {
        height: f32,
        open: f32,
        glide: bool,
    }

    impl Render for Probe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                div().debug_selector(|| "grow".into()).child(
                    Grow::new("grow", div().w_full().h(px(self.height)))
                        .open(self.open)
                        .glide(self.glide),
                ),
            )
        }
    }

    fn probe(
        cx: &mut TestAppContext,
        open: f32,
        glide: bool,
    ) -> (Entity<Probe>, &mut VisualTestContext) {
        cx.update(gpui_kit::init);
        bare_probe(cx, open, glide)
    }

    /// A probe with no theme installed.
    fn bare_probe(
        cx: &mut TestAppContext,
        open: f32,
        glide: bool,
    ) -> (Entity<Probe>, &mut VisualTestContext) {
        let (view, cx) = cx.add_window_view(|_, _| Probe {
            height: 100.,
            open,
            glide,
        });
        cx.run_until_parked();
        (view, cx)
    }

    fn redraw(view: &Entity<Probe>, cx: &mut VisualTestContext) {
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
    }

    fn height(cx: &mut VisualTestContext) -> f32 {
        cx.debug_bounds("grow").unwrap().size.height.as_f32()
    }

    #[gpui_kit::test]
    fn a_growing_row_glides_to_its_new_height(cx: &mut TestAppContext) {
        let (view, cx) = probe(cx, 1., true);
        assert_eq!(height(cx), 100., "first drawn at its height");

        view.update(cx, |p, cx| {
            p.height = 200.;
            cx.notify();
        });
        cx.run_until_parked();
        redraw(&view, cx);
        assert_eq!(height(cx), 100., "it sets out from where it was");

        cx.executor().advance_clock(Duration::from_millis(60));
        redraw(&view, cx);
        let mid = height(cx);
        assert!(mid > 100. && mid < 200., "mid-glide at {mid}");

        cx.executor().advance_clock(Duration::from_millis(400));
        redraw(&view, cx);
        assert_eq!(height(cx), 200.);
    }

    #[gpui_kit::test]
    fn without_glide_or_with_reduced_motion_growth_lands(cx: &mut TestAppContext) {
        let (view, cx) = probe(cx, 1., false);
        view.update(cx, |p, cx| {
            p.height = 200.;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(height(cx), 200., "on the same frame, from its one layout");

        cx.update(|_, cx| cx.set_reduce_motion(true));
        view.update(cx, |p, cx| {
            p.glide = true;
            p.height = 300.;
            cx.notify();
        });
        cx.run_until_parked();
        redraw(&view, cx);
        assert_eq!(height(cx), 300.);
    }

    #[gpui_kit::test]
    fn an_opening_row_lays_out_at_its_share(cx: &mut TestAppContext) {
        let (view, cx) = probe(cx, 0., false);
        assert_eq!(height(cx), 0., "unmeasured and shut");
        view.update(cx, |p, cx| {
            p.open = 0.5;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(height(cx), 50.);
    }

    #[gpui_kit::test]
    fn it_glides_without_a_theme(cx: &mut TestAppContext) {
        let (view, cx) = bare_probe(cx, 1., true);
        assert_eq!(height(cx), 100.);
        view.update(cx, |p, cx| {
            p.height = 200.;
            cx.notify();
        });
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(60));
        redraw(&view, cx);
        let mid = height(cx);
        assert!(mid > 100. && mid < 200., "mid-glide at {mid}");
        cx.executor().advance_clock(Duration::from_millis(400));
        redraw(&view, cx);
        assert_eq!(height(cx), 200.);
    }
}
