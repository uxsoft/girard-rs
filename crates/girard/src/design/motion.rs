//! Spinners and shimmers turned by the clock.

use super::*;

/// How often a [`stepped_spinner`]'s view redraws to turn it.
pub const SPINNER_STEP: std::time::Duration = std::time::Duration::from_millis(80);

/// A small spinner turned by the wall clock rather than an animation. An
/// animation redraws its view and every view above it each frame; this one
/// turns only when its view redraws, which the view does every
/// [`SPINNER_STEP`] while it shows one.
pub fn stepped_spinner(color: Hsla) -> gpui_kit::component::Icon {
    use std::sync::LazyLock;
    use std::time::Instant;
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    // One turn per 0.8 s, as the animated spinner.
    let turn = (START.elapsed().as_secs_f32() / 0.8).fract();
    gpui_kit::component::Icon::new(gpui_kit::component::IconName::Loader)
        .xsmall()
        .text_color(color)
        .rotate(percentage(turn))
}

/// How long the working label's highlight takes to sweep across it.
pub(super) const SHIMMER_SWEEP: f32 = 2.;
/// Half the highlight's width, as a share of the label's.
pub(super) const SHIMMER_SPREAD: f32 = 0.3;

/// `text` with a highlight sweeping across it in `highlight` over `base`,
/// moved by the wall clock like a [`stepped_spinner`]: it steps only when
/// its view redraws, every [`SPINNER_STEP`] while the view shows a spinner,
/// rather than asking for a frame every frame. Still, under reduced motion.
pub fn stepped_shimmer(
    text: impl Into<SharedString>,
    base: Hsla,
    highlight: Hsla,
    cx: &App,
) -> StyledText {
    use std::sync::LazyLock;
    use std::time::Instant;
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    let text = text.into();
    if cx.reduce_motion() {
        let all = 0..text.len();
        return StyledText::new(text).with_highlights([(all, HighlightStyle::color(highlight))]);
    }
    let phase = (START.elapsed().as_secs_f32() / SHIMMER_SWEEP).fract();
    let chars = text.char_indices().collect::<Vec<_>>();
    let weights = shimmer_weights(chars.len(), phase);
    let runs = chars
        .iter()
        .zip(weights)
        .map(|(&(at, c), lit)| {
            let color = base.blend(highlight.opacity(lit));
            (at..at + c.len_utf8(), HighlightStyle::color(color))
        })
        .collect::<Vec<_>>();
    StyledText::new(text).with_highlights(runs)
}

/// How lit each of `len` characters is, from 0 to 1, with the highlight
/// `phase` of the way through its sweep. It enters from before the first
/// character and leaves past the last, softening toward its edges.
pub(super) fn shimmer_weights(len: usize, phase: f32) -> Vec<f32> {
    let center = -SHIMMER_SPREAD + phase * (1. + 2. * SHIMMER_SPREAD);
    (0..len)
        .map(|ix| {
            let at = (ix as f32 + 0.5) / len as f32;
            let near = (1. - (at - center).abs() / SHIMMER_SPREAD).clamp(0., 1.);
            near * near * (3. - 2. * near)
        })
        .collect()
}

/// The ring of what waits for the user: it differs from the spinner and the
/// dots in shape, not just color.
pub fn waiting_ring(cx: &App) -> Div {
    div()
        .size(px(7.))
        .rounded_full()
        .border_1()
        .border_color(brand(cx).accent)
}

/// A [`stepped_spinner`] in a view of its own, `size` across when given, so
/// turning it redraws only it and not the view it sits in.
pub struct SpinnerView {
    size: Option<Pixels>,
    ticker: SpinTicker,
}

impl SpinnerView {
    pub fn new(size: Option<Pixels>) -> Self {
        Self {
            size,
            ticker: SpinTicker::default(),
        }
    }
}

impl Render for SpinnerView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ticker.spin(true, cx);
        let spinner = stepped_spinner(brand(cx).accent);
        match self.size {
            Some(size) => spinner.size(size),
            None => spinner,
        }
    }
}

/// Redraws a view [`SPINNER_STEP`] after each drawing that shows a
/// [`stepped_spinner`]. Only the view's render arms it, so it stops by itself
/// once the view isn't drawn, and a slow frame only delays the next step,
/// whose angle comes from the clock anyway.
#[derive(Default)]
pub struct SpinTicker {
    step: Option<gpui_kit::Task<()>>,
    /// A step is pending; cleared when it fires.
    pending: std::rc::Rc<std::cell::Cell<bool>>,
}

impl SpinTicker {
    /// Call from the view's render with whether it shows a spinner.
    pub fn spin<V: 'static>(&mut self, spinning: bool, cx: &mut Context<V>) {
        if !spinning {
            self.step = None;
            self.pending.set(false);
        } else if !self.pending.replace(true) {
            let pending = self.pending.clone();
            self.step = Some(cx.spawn(async move |view, cx| {
                cx.background_executor().timer(SPINNER_STEP).await;
                pending.set(false);
                view.update(cx, |_, cx| cx.notify()).ok();
            }));
        }
    }

    /// A step is pending.
    #[cfg(test)]
    pub fn armed(&self) -> bool {
        self.pending.get()
    }
}
