//! A conversation's images in a modal that fills most of the window, with
//! zoom, panning and previous/next through the whole conversation.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, StyledExt as _, WindowExt as _,
    button::ButtonVariants as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Space the viewer leaves around itself inside the window.
const MARGIN: Pixels = px(24.);
const MIN_SCALE: f32 = 0.1;
const MAX_SCALE: f32 = 8.;
/// Zoom factor of one button press or key press.
const STEP: f32 = 1.25;
/// Zoom factor per pixel the scroll wheel moves.
const WHEEL: f32 = 1.002;

/// Which image of the conversation an image is, to open the viewer at it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImageKey {
    /// Picture `n` of transcript row `row`: a tool's image or an attachment.
    Item { row: usize, n: usize },
    /// A Markdown image, by its resolved path or URL.
    Markdown(SharedString),
    /// A Mermaid diagram, by its source.
    Mermaid(SharedString),
}

/// Where "Open in default app" sends an image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenTarget {
    Path(PathBuf),
    Url(SharedString),
}

#[derive(Clone)]
pub struct GalleryImage {
    pub source: ImageSource,
    pub key: ImageKey,
    pub label: SharedString,
    /// Natural size in pixels, when known; zooming needs it.
    pub size: Option<Size<f32>>,
    pub open: Option<OpenTarget>,
    /// Drawn sharp at any size, so fitting may enlarge it.
    pub vector: bool,
}

impl GalleryImage {
    /// A picture saved on disk whose size is known.
    pub fn file(key: ImageKey, path: &Path, width: u32, height: u32) -> Self {
        Self {
            source: path.to_path_buf().into(),
            key,
            label: file_label(path),
            size: Some(size(width.max(1) as f32, height.max(1) as f32)),
            open: Some(OpenTarget::Path(path.to_path_buf())),
            vector: is_svg(path),
        }
    }
}

pub fn file_label(path: &Path) -> SharedString {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
        .into()
}

pub fn is_svg(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
}

/// The natural size of encoded image `bytes`.
pub fn bytes_size(bytes: &[u8]) -> Option<Size<f32>> {
    if let Ok(tree) = resvg::usvg::Tree::from_data(bytes, &resvg::usvg::Options::default()) {
        let s = tree.size();
        return Some(size(s.width(), s.height()));
    }
    let s = imagesize::blob_size(bytes).ok()?;
    Some(size(s.width as f32, s.height as f32))
}

/// The natural size of the image file at `path`.
pub fn file_size(path: &Path) -> Option<Size<f32>> {
    if is_svg(path) {
        return bytes_size(&std::fs::read(path).ok()?);
    }
    let s = imagesize::size(path).ok()?;
    Some(size(s.width as f32, s.height as f32))
}

/// Opens `images` in the viewer, showing the one with `key` (or the first).
pub fn open(images: Vec<GalleryImage>, key: &ImageKey, window: &mut Window, cx: &mut App) {
    if images.is_empty() {
        return;
    }
    let index = images.iter().position(|i| &i.key == key).unwrap_or(0);
    let viewer = cx.new(|cx| ImageViewer::new(images, index, cx));
    window.open_dialog(cx, {
        let viewer = viewer.clone();
        move |dialog, window, _| {
            let viewport = window.viewport_size();
            dialog
                .w(viewport.width - MARGIN * 2.)
                .h(viewport.height - MARGIN * 2.)
                .margin_top(MARGIN)
                .p_0()
                .gap_0()
                .overflow_hidden()
                .close_button(false)
                .child(viewer.clone())
        }
    });
    // The dialog took focus; give it to the viewer inside so it hears keys.
    // Again once the click has been handled: a Markdown image's text view
    // takes focus back when the button is released.
    let focus = viewer.read(cx).focus_handle.clone();
    focus.focus(window, cx);
    window.defer(cx, move |window, cx| focus.focus(window, cx));
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Zoom {
    Fit,
    Scale(f32),
}

pub struct ImageViewer {
    images: Vec<GalleryImage>,
    index: usize,
    zoom: Zoom,
    /// Offset of the image's centre from the stage's centre.
    pan: Point<Pixels>,
    /// Pointer position and pan when a drag started.
    drag: Option<(Point<Pixels>, Point<Pixels>)>,
    /// Where the stage was last laid out, in window coordinates.
    stage: Rc<Cell<Option<Bounds<Pixels>>>>,
    focus_handle: FocusHandle,
}

impl ImageViewer {
    fn new(images: Vec<GalleryImage>, index: usize, cx: &mut Context<Self>) -> Self {
        Self {
            images,
            index,
            zoom: Zoom::Fit,
            pan: Point::default(),
            drag: None,
            stage: Rc::default(),
            focus_handle: cx.focus_handle(),
        }
    }

    fn image(&self) -> &GalleryImage {
        &self.images[self.index]
    }

    fn stage_size(&self) -> Option<Size<f32>> {
        let bounds = self.stage.get()?;
        Some(size(
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
        ))
    }

    /// The scale the current image is drawn at, when it can be zoomed.
    fn scale(&self) -> Option<f32> {
        let natural = self.image().size?;
        Some(match self.zoom {
            Zoom::Fit => fit_scale(natural, self.stage_size()?, self.image().vector),
            Zoom::Scale(scale) => scale,
        })
    }

    fn show(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.images.len() && index != self.index {
            self.index = index;
            self.fit(cx);
        }
    }

    fn previous(&mut self, cx: &mut Context<Self>) {
        self.show(self.index.saturating_sub(1), cx);
    }

    fn next(&mut self, cx: &mut Context<Self>) {
        self.show(self.index + 1, cx);
    }

    fn fit(&mut self, cx: &mut Context<Self>) {
        self.zoom = Zoom::Fit;
        self.pan = Point::default();
        self.drag = None;
        cx.notify();
    }

    /// Zooms to `scale`, keeping the image point under `anchor` (window
    /// coordinates; the stage's centre when `None`) where it is.
    fn zoom_to(&mut self, scale: f32, anchor: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let (Some(old), Some(natural), Some(stage)) =
            (self.scale(), self.image().size, self.stage.get())
        else {
            return;
        };
        let scale = scale.clamp(MIN_SCALE, MAX_SCALE);
        let offset = anchor.map_or(Point::default(), |anchor| anchor - stage.center());
        let pan = zoom_about(self.pan, offset, old, scale);
        self.zoom = Zoom::Scale(scale);
        self.pan = clamp_pan(pan, natural, scale, self.stage_size().unwrap_or(natural));
        cx.notify();
    }

    fn zoom_by(&mut self, factor: f32, anchor: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        if let Some(scale) = self.scale() {
            self.zoom_to(scale * factor, anchor, cx);
        }
    }

    /// Between fitting the window and the image's own size.
    fn toggle_actual_size(&mut self, anchor: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        if self.zoom == Zoom::Fit {
            self.zoom_to(1., anchor, cx);
        } else {
            self.fit(cx);
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if keystroke.modifiers.alt {
            return;
        }
        match keystroke.key.as_str() {
            "left" => self.previous(cx),
            "right" => self.next(cx),
            "=" | "+" => self.zoom_by(STEP, None, cx),
            "-" => self.zoom_by(1. / STEP, None, cx),
            "0" => self.fit(cx),
            "1" => self.zoom_to(1., None, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn open_externally(&self, cx: &mut App) {
        match &self.image().open {
            Some(OpenTarget::Path(path)) => crate::launch::open_url(path),
            Some(OpenTarget::Url(url)) => cx.open_url(url),
            None => {}
        }
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let image = self.image();
        let zoomable = self.scale().is_some();
        let count = self.images.len();
        let percent = self
            .scale()
            .map_or("Fit".to_string(), |s| format!("{:.0}%", s * 100.));
        h_flex()
            .flex_shrink_0()
            .w_full()
            .gap_1()
            .px_3()
            .py_1p5()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_sm()
                    .font_semibold()
                    .child(image.label.clone()),
            )
            .when(count > 1, |row| {
                row.child(
                    div()
                        .px_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("{} / {count}", self.index + 1)),
                )
            })
            .child(
                crate::design::button("image-zoom-out")
                    .ghost()
                    .icon(Icon::new(IconName::ZoomOut))
                    .tooltip("Zoom out (−)")
                    .disabled(!zoomable)
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_by(1. / STEP, None, cx))),
            )
            .child(
                crate::design::button("image-zoom-level")
                    .ghost()
                    .min_w(px(56.))
                    .label(percent)
                    .tooltip("Fit to window (0)")
                    .disabled(!zoomable)
                    .on_click(cx.listener(|this, _, _, cx| this.fit(cx))),
            )
            .child(
                crate::design::button("image-zoom-in")
                    .ghost()
                    .icon(Icon::new(IconName::ZoomIn))
                    .tooltip("Zoom in (+)")
                    .disabled(!zoomable)
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_by(STEP, None, cx))),
            )
            .child(
                crate::design::button("image-actual-size")
                    .ghost()
                    .icon(Icon::new(IconName::Scan))
                    .tooltip(if self.zoom == Zoom::Fit {
                        "Actual size (1)"
                    } else {
                        "Fit to window (0)"
                    })
                    .disabled(!zoomable)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_actual_size(None, cx))),
            )
            .when(image.open.is_some(), |row| {
                row.child(
                    crate::design::button("image-open")
                        .ghost()
                        .icon(Icon::new(IconName::ExternalLink))
                        .tooltip("Open in default app")
                        .on_click(cx.listener(|this, _, _, cx| this.open_externally(cx))),
                )
            })
            .child(
                crate::design::button("image-close")
                    .ghost()
                    .icon(Icon::new(IconName::X))
                    .tooltip("Close (Esc)")
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            )
    }

    fn stage(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let image = self.image();
        let measured = self.stage.clone();
        let measure = canvas(
            move |bounds, window, _| {
                if measured.get() != Some(bounds) {
                    measured.set(Some(bounds));
                    window.refresh();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        let picture = match (image.size, self.scale(), self.stage_size()) {
            (Some(natural), Some(scale), Some(stage)) => {
                let (w, h) = (natural.width * scale, natural.height * scale);
                let left = (stage.width - w) / 2. + f32::from(self.pan.x);
                let top = (stage.height - h) / 2. + f32::from(self.pan.y);
                img(image.source.clone())
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(w))
                    .h(px(h))
                    .into_any_element()
            }
            (Some(_), _, _) => Empty.into_any_element(),
            // Without a size, show it fitted and don't zoom.
            (None, _, _) => img(image.source.clone())
                .size_full()
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
        };

        let pannable = self.drag.is_some() || self.can_pan();
        let stage = div()
            .id("image-stage")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .when(pannable, |d| d.cursor_grab())
            .when(self.drag.is_some(), |d| d.cursor_grabbing())
            .child(measure)
            .child(picture)
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, window, cx| {
                let delta = event.delta.pixel_delta(window.line_height()).y;
                let delta = f32::from(delta);
                if delta != 0. {
                    this.zoom_by(WHEEL.powf(delta), Some(event.position), cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    if event.click_count == 2 {
                        this.toggle_actual_size(Some(event.position), cx);
                    } else if this.can_pan() {
                        this.drag = Some((event.position, this.pan));
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                let Some((start, pan)) = this.drag else {
                    return;
                };
                if event.pressed_button != Some(MouseButton::Left) {
                    this.drag = None;
                    cx.notify();
                    return;
                }
                let (Some(natural), Some(scale), Some(stage)) =
                    (this.image().size, this.scale(), this.stage_size())
                else {
                    return;
                };
                this.pan = clamp_pan(pan + (event.position - start), natural, scale, stage);
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.drag = None;
                    cx.notify();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.drag = None;
                    cx.notify();
                }),
            )
            .when(self.images.len() > 1, |stage| {
                let edge = |id: &'static str, icon: IconName, tooltip: &'static str| {
                    crate::design::button(id)
                        .ghost()
                        .icon(Icon::new(icon))
                        .tooltip(tooltip)
                        .rounded_full()
                        .bg(cx.theme().background.opacity(0.85))
                };
                stage
                    .child(
                        div()
                            .absolute()
                            .left_2()
                            .top_0()
                            .bottom_0()
                            .flex()
                            .items_center()
                            .child(
                                edge(
                                    "image-previous",
                                    IconName::ChevronLeft,
                                    "Previous image (←)",
                                )
                                .disabled(self.index == 0)
                                .on_click(cx.listener(|this, _, _, cx| this.previous(cx))),
                            ),
                    )
                    .child(
                        div()
                            .absolute()
                            .right_2()
                            .top_0()
                            .bottom_0()
                            .flex()
                            .items_center()
                            .child(
                                edge("image-next", IconName::ChevronRight, "Next image (→)")
                                    .disabled(self.index + 1 >= self.images.len())
                                    .on_click(cx.listener(|this, _, _, cx| this.next(cx))),
                            ),
                    )
            });
        #[cfg(test)]
        let stage = stage.test_support();
        stage
    }

    /// Whether the image is larger than the stage, so dragging moves it.
    fn can_pan(&self) -> bool {
        let (Some(natural), Some(scale), Some(stage)) =
            (self.image().size, self.scale(), self.stage_size())
        else {
            return false;
        };
        natural.width * scale > stage.width + 0.5 || natural.height * scale > stage.height + 0.5
    }
}

impl Focusable for ImageViewer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ImageViewer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewer = v_flex()
            .id("image-viewer")
            .key_context("ImageViewer")
            .on_key_down(cx.listener(Self::on_key_down))
            .size_full()
            .min_h_0()
            .child(self.toolbar(cx))
            .child(self.stage(cx));
        #[cfg(test)]
        let viewer = viewer.test_support();
        viewer.track_focus(&self.focus_handle)
    }
}

/// The scale that fits `natural` inside `stage`; raster images are never
/// enlarged past their own size.
pub fn fit_scale(natural: Size<f32>, stage: Size<f32>, vector: bool) -> f32 {
    let scale = (stage.width / natural.width.max(1.)).min(stage.height / natural.height.max(1.));
    let scale = if vector { scale } else { scale.min(1.) };
    scale.max(f32::EPSILON)
}

/// The pan that keeps the image point at `anchor` (relative to the stage's
/// centre) in place when the scale changes from `old` to `new`.
pub fn zoom_about(pan: Point<Pixels>, anchor: Point<Pixels>, old: f32, new: f32) -> Point<Pixels> {
    anchor - (anchor - pan) * (new / old)
}

/// Keeps an image larger than the stage covering it, and centres it along
/// an axis where it fits.
pub fn clamp_pan(
    pan: Point<Pixels>,
    natural: Size<f32>,
    scale: f32,
    stage: Size<f32>,
) -> Point<Pixels> {
    let axis = |pan: Pixels, image: f32, stage: f32| {
        let room = ((image - stage) / 2.).max(0.);
        px(f32::from(pan).clamp(-room, room))
    };
    point(
        axis(pan.x, natural.width * scale, stage.width),
        axis(pan.y, natural.height * scale, stage.height),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn fits_without_enlarging_raster_images() {
        let stage = size(800., 600.);
        assert_eq!(fit_scale(size(1600., 600.), stage, false), 0.5);
        assert_eq!(fit_scale(size(100., 100.), stage, false), 1.);
        assert_eq!(fit_scale(size(100., 100.), stage, true), 6.);
    }

    #[::core::prelude::v1::test]
    fn zooming_keeps_the_point_under_the_pointer() {
        let pan = point(px(10.), px(-20.));
        let anchor = point(px(100.), px(50.));
        let (old, new) = (0.5, 2.);
        let zoomed = zoom_about(pan, anchor, old, new);
        // The image point under the anchor, before and after.
        let before = (anchor - pan) * (1. / old);
        let after = (anchor - zoomed) * (1. / new);
        assert!((f32::from(before.x) - f32::from(after.x)).abs() < 1e-3);
        assert!((f32::from(before.y) - f32::from(after.y)).abs() < 1e-3);
    }

    #[::core::prelude::v1::test]
    fn panning_stays_within_the_image() {
        let stage = size(800., 600.);
        // Wider than the stage: 200px to spare each side; fits vertically.
        let pan = clamp_pan(point(px(500.), px(40.)), size(1200., 400.), 1., stage);
        assert_eq!(pan, point(px(200.), px(0.)));
        let pan = clamp_pan(point(px(-500.), px(0.)), size(1200., 400.), 1., stage);
        assert_eq!(pan, point(px(-200.), px(0.)));
    }

    #[::core::prelude::v1::test]
    fn reads_natural_sizes() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="30"></svg>"#;
        assert_eq!(bytes_size(svg), Some(size(40., 30.)));
        assert_eq!(bytes_size(b"not an image"), None);
    }
}
