//! A conversation's images in a lightbox over the dimmed window, with zoom,
//! panning and previous/next through the whole conversation. Its tools sit
//! in one pill at the bottom; clicking outside the picture closes it.

use crate::design::px;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, StyledExt as _, WindowExt as _,
    button::ButtonVariants as _, h_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Room around the picture for its name above and the tools below.
const TOP: f32 = 44.;
const BOTTOM: f32 = 72.;
const SIDES: f32 = 56.;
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
            // The dialog keeps its margin; the viewer darkens what's inside.
            dialog
                .w(viewport.width)
                .h(viewport.height)
                .margin_top(px(0.))
                .p_0()
                .gap_0()
                .overflow_hidden()
                .close_button(false)
                .bg(gpui_kit::transparent_black())
                .border_0()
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

    /// Where the picture is drawn inside the stage: left, top, width and
    /// height. `None` while it isn't laid out or its size is unknown.
    fn picture(&self) -> Option<Bounds<Pixels>> {
        let (natural, scale, stage) = (self.image().size?, self.scale()?, self.stage_size()?);
        let (w, h) = (natural.width * scale, natural.height * scale);
        Some(Bounds::new(
            point(
                gpui_kit::px((stage.width - w) / 2. + f32::from(self.pan.x)),
                gpui_kit::px((stage.height - h) / 2. + f32::from(self.pan.y)),
            ),
            size(gpui_kit::px(w), gpui_kit::px(h)),
        ))
    }

    /// Whether `position` (window coordinates) is off the picture, so a
    /// click there closes the viewer.
    fn off_picture(&self, position: Point<Pixels>) -> bool {
        let (Some(stage), Some(picture)) = (self.stage.get(), self.picture()) else {
            return false;
        };
        !picture.contains(&(position - stage.origin))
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

    /// The picture's file, when it has one the clipboard can hold.
    fn copyable(&self) -> Option<(PathBuf, ImageFormat)> {
        let Some(OpenTarget::Path(path)) = &self.image().open else {
            return None;
        };
        let ext = path.extension()?.to_string_lossy().to_lowercase();
        let format = match ext.as_str() {
            "png" => ImageFormat::Png,
            "jpg" | "jpeg" => ImageFormat::Jpeg,
            "webp" => ImageFormat::Webp,
            "gif" => ImageFormat::Gif,
            "svg" => ImageFormat::Svg,
            "bmp" => ImageFormat::Bmp,
            _ => return None,
        };
        Some((path.clone(), format))
    }

    fn copy_image(&self, window: &mut Window, cx: &mut App) {
        let Some((path, format)) = self.copyable() else {
            return;
        };
        match std::fs::read(&path) {
            Ok(bytes) => {
                cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(format, bytes)));
            }
            Err(e) => window.push_notification(format!("Couldn't copy the picture: {e}"), cx),
        }
    }

    /// The picture's name and place in the conversation, over its top left.
    fn caption(&self) -> impl IntoElement {
        h_flex()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(TOP))
            .px_4()
            .gap_2()
            .text_sm()
            .text_color(gpui_kit::white())
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .font_semibold()
                    .child(self.image().label.clone()),
            )
            .when(self.images.len() > 1, |row| {
                row.child(
                    div()
                        .flex_shrink_0()
                        .text_color(gpui_kit::white().opacity(0.6))
                        .child(format!("{} / {}", self.index + 1, self.images.len())),
                )
            })
    }

    /// Every tool, in one pill under the picture.
    fn tools(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let image = self.image();
        let zoomable = self.scale().is_some();
        let count = self.images.len();
        let percent = self
            .scale()
            .map_or("Fit".to_string(), |s| format!("{:.0}%", s * 100.));
        let tool = |id: &'static str, icon: IconName, tooltip: &'static str| {
            crate::design::compact_button(id)
                .ghost()
                .icon(Icon::new(icon))
                .tooltip(tooltip)
                .rounded_full()
        };
        let divider = || div().w(px(1.)).h(px(16.)).mx_1().bg(theme.border);
        h_flex()
            .absolute()
            .bottom_0()
            .left_0()
            .right_0()
            .h(px(BOTTOM))
            .justify_center()
            .child(
                h_flex()
                    .id("image-tools")
                    .occlude()
                    .gap_0p5()
                    .p_1()
                    .rounded_full()
                    .bg(theme.popover)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_lg()
                    .when(count > 1, |pill| {
                        pill.child(
                            tool("image-tool-previous", IconName::ChevronLeft, "Previous (←)")
                                .disabled(self.index == 0)
                                .on_click(cx.listener(|this, _, _, cx| this.previous(cx))),
                        )
                        .child(
                            div()
                                .px_1()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("{} / {count}", self.index + 1)),
                        )
                        .child(
                            tool("image-tool-next", IconName::ChevronRight, "Next (→)")
                                .disabled(self.index + 1 >= count)
                                .on_click(cx.listener(|this, _, _, cx| this.next(cx))),
                        )
                        .child(divider())
                    })
                    .child(
                        tool("image-zoom-out", IconName::ZoomOut, "Zoom out (−)")
                            .disabled(!zoomable)
                            .on_click(
                                cx.listener(|this, _, _, cx| this.zoom_by(1. / STEP, None, cx)),
                            ),
                    )
                    .child(
                        crate::design::compact_button("image-zoom-level")
                            .ghost()
                            .min_w(px(52.))
                            .label(percent)
                            .tooltip("Fit to window (0)")
                            .disabled(!zoomable)
                            .rounded_full()
                            .on_click(cx.listener(|this, _, _, cx| this.fit(cx))),
                    )
                    .child(
                        tool("image-zoom-in", IconName::ZoomIn, "Zoom in (+)")
                            .disabled(!zoomable)
                            .on_click(cx.listener(|this, _, _, cx| this.zoom_by(STEP, None, cx))),
                    )
                    .child(
                        tool(
                            "image-actual-size",
                            IconName::Scan,
                            if self.zoom == Zoom::Fit {
                                "Actual size (1)"
                            } else {
                                "Fit to window (0)"
                            },
                        )
                        .disabled(!zoomable)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_actual_size(None, cx))),
                    )
                    .when(self.copyable().is_some() || image.open.is_some(), |pill| {
                        pill.child(divider())
                    })
                    .when(self.copyable().is_some(), |pill| {
                        pill.child(tool("image-copy", IconName::Copy, "Copy picture").on_click(
                            cx.listener(|this, _, window, cx| this.copy_image(window, cx)),
                        ))
                    })
                    .when(image.open.is_some(), |pill| {
                        pill.child(
                            tool("image-open", IconName::ExternalLink, "Open in default app")
                                .on_click(cx.listener(|this, _, _, cx| this.open_externally(cx))),
                        )
                    }),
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

        let picture = match (image.size, self.picture()) {
            (Some(_), Some(at)) => img(image.source.clone())
                .absolute()
                .left(at.origin.x)
                .top(at.origin.y)
                .w(at.size.width)
                .h(at.size.height)
                .into_any_element(),
            (Some(_), None) => Empty.into_any_element(),
            // Without a size, show it fitted and don't zoom.
            (None, _) => img(image.source.clone())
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
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                let delta = event.delta.pixel_delta(window.line_height()).y;
                let delta = f32::from(delta);
                if delta != 0. {
                    this.zoom_by(WHEEL.powf(delta), Some(event.position), cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    // The viewer around the stage closes on clicks too.
                    cx.stop_propagation();
                    if this.off_picture(event.position) {
                        window.close_dialog(cx);
                    } else if event.click_count == 2 {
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
                                div().occlude().child(
                                    edge(
                                        "image-previous",
                                        IconName::ChevronLeft,
                                        "Previous image (←)",
                                    )
                                    .disabled(self.index == 0)
                                    .on_click(cx.listener(|this, _, _, cx| this.previous(cx))),
                                ),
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
                                div().occlude().child(
                                    edge("image-next", IconName::ChevronRight, "Next image (→)")
                                        .disabled(self.index + 1 >= self.images.len())
                                        .on_click(cx.listener(|this, _, _, cx| this.next(cx))),
                                ),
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
        let theme = cx.theme();
        let viewer = div()
            .id("image-viewer")
            .key_context("ImageViewer")
            .on_key_down(cx.listener(Self::on_key_down))
            .relative()
            .size_full()
            .rounded(theme.radius_lg)
            .bg(gpui_kit::black().opacity(0.85))
            // Around the picture's room, a click closes it too.
            .on_mouse_down(MouseButton::Left, |_, window, cx| window.close_dialog(cx))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .pt(px(TOP))
                    .pb(px(BOTTOM))
                    .px(px(SIDES))
                    .flex()
                    .flex_col()
                    .child(self.stage(cx)),
            )
            .child(self.caption())
            .child(self.tools(cx));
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
        gpui_kit::px(f32::from(pan).clamp(-room, room))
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

    #[::core::prelude::v1::test]
    #[ignore = "requires Vulkan; writes isolated screenshots under target/image-viewer-ui-test"]
    fn image_viewer_ui_preview() {
        use crate::assets::Assets;
        use gpui_kit::component::{Theme, ThemeMode};
        use gpui_kit::test::TestWindowExt as _;
        use std::sync::Arc;

        struct Host;
        impl Render for Host {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div().size_full().bg(cx.theme().background)
            }
        }
        let output =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/image-viewer-ui-test");
        std::fs::create_dir_all(&output).unwrap();
        let temp = tempfile::tempdir().unwrap();
        // Two pictures: a warm and a cool gradient.
        let images: Vec<GalleryImage> = [
            ([20, 120, 110], [240, 160, 20]),
            ([30, 60, 140], [120, 60, 230]),
        ]
        .into_iter()
        .enumerate()
        .map(|(n, (from, to))| {
            let path = temp.path().join(format!("picture-{n}.png"));
            image::RgbImage::from_fn(1600, 1000, |_, y| {
                let t = y as f32 / 1000.;
                image::Rgb(std::array::from_fn(|i| {
                    (from[i] as f32 + (to[i] as f32 - from[i] as f32) * t) as u8
                }))
            })
            .save(&path)
            .unwrap();
            GalleryImage::file(ImageKey::Item { row: 0, n }, &path, 1600, 1000)
        })
        .collect();
        for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
            let mut cx = HeadlessAppContext::with_platform(
                Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
                Arc::new(Assets),
                gpui_kit::platform::current_headless_renderer,
            );
            cx.update(|cx| {
                gpui_kit::init(cx);
                crate::design::init(cx);
                Theme::change(mode, None, cx);
            });
            let handle = cx
                .open_window(size(px(1100.), px(720.)), |window, cx| {
                    let host = cx.new(|_| Host);
                    cx.new(|cx| gpui_kit::base::Root::new(host, window, cx))
                })
                .unwrap();
            let images = images.clone();
            cx.update_window(handle.into(), |_, window, cx| {
                open(images.clone(), &images[1].key, window, cx)
            })
            .unwrap();
            for _ in 0..5 {
                cx.run_until_parked();
                cx.advance_clock(std::time::Duration::from_millis(200));
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
            }
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("viewer-{appearance}.png")))
                .unwrap();
        }
    }

    mod clicks {
        use super::super::{GalleryImage, ImageKey, open};
        use gpui_kit::component::WindowExt as _;
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{
            AppContext as _, Context, IntoElement, Modifiers, MouseButton, Pixels, Point, Render,
            Styled as _, TestAppContext, VisualTestContext, Window, div, point, px, size,
        };

        struct Host;

        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full()
            }
        }

        #[gpui_kit::test]
        fn clicking_beside_the_picture_closes_it(cx: &mut TestAppContext) {
            cx.update(|cx| {
                gpui_kit::init(cx);
                crate::design::init(cx);
            });
            let (_, cx) = cx.add_window_view(|window, cx| {
                let view = cx.new(|_| Host);
                gpui_kit::base::Root::new(view, window, cx)
            });
            cx.simulate_resize(size(px(1000.), px(800.)));
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join("board.png");
            std::fs::write(&path, b"").unwrap();
            let key = ImageKey::Item { row: 0, n: 0 };
            let open_viewer = |cx: &mut VisualTestContext| {
                let image = GalleryImage::file(key.clone(), &path, 400, 300);
                cx.update(|window, cx| open(vec![image], &key, window, cx));
                for _ in 0..3 {
                    cx.run_until_parked();
                    cx.update(|window, cx| window.render_frame(cx));
                }
            };
            let click = |cx: &mut VisualTestContext, at: Point<Pixels>| {
                cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
                cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
                cx.run_until_parked();
                cx.update(|window, cx| window.has_active_dialog(cx))
            };

            open_viewer(cx);
            // The 400×300 picture sits in the middle; clicking it keeps it.
            assert!(click(cx, point(px(500.), px(400.))));
            // Beside it, on the stage, closes it.
            assert!(!click(cx, point(px(150.), px(400.))));
            // So does the dark room above it.
            open_viewer(cx);
            assert!(!click(cx, point(px(500.), px(40.))));
        }
    }
}
