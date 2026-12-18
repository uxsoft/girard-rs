//! Markdown beyond what the text view draws itself: Mermaid diagrams and
//! LaTeX math, both rendered to SVG off the main thread while parsing, and
//! in a conversation, images and diagrams that open in the image viewer.

use crate::design::px;
use std::cell::Cell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hasher as _};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, LazyLock, Mutex};

use gpui_kit::base::markdown_ast::{self as mdast, Node};
use gpui_kit::base::{
    InlineElement, InlineRenderContext, MarkdownExtensions, MarkdownNode, MarkdownParseContext,
    MarkdownPlugin, TextSelection,
};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::chat::edit::search_marks;
use crate::chat::peek::PathText;
use crate::edit_diff::display_path;
use crate::file_ref::FileRef;
use crate::image_viewer::{GalleryImage, ImageKey};
use crate::session::Session;

/// Mermaid diagrams and LaTeX math, for every Markdown view. Built once so
/// the parsed documents survive re-renders.
pub fn extensions() -> MarkdownExtensions {
    static EXTENSIONS: LazyLock<MarkdownExtensions> = LazyLock::new(|| {
        MarkdownExtensions::default()
            .plugin(MermaidPlugin(None))
            .plugin(MathBlockPlugin)
            .plugin(MathInlinePlugin)
            .parser_revision(1)
    });
    EXTENSIONS.clone()
}

/// The session a conversation's Markdown belongs to.
#[derive(Clone)]
pub struct Conversation {
    pub cwd: PathBuf,
    pub session: WeakEntity<Session>,
}

impl Conversation {
    /// Opens the conversation's images in the viewer at `key`.
    fn open(&self, key: ImageKey, window: &mut Window, cx: &mut App) {
        TextSelection::end(window, cx);
        cx.stop_propagation();
        if let Some(session) = self.session.upgrade() {
            crate::chat::open_image(&session, key, window, cx);
        }
    }
}

/// [`extensions`] for one conversation, whose images and diagrams open in
/// the image viewer. Build once per session so parsed documents survive
/// re-renders.
pub fn conversation_extensions(conversation: Conversation) -> MarkdownExtensions {
    MarkdownExtensions::default()
        .plugin(MermaidPlugin(Some(conversation.clone())))
        .plugin(ImagePlugin(conversation.clone()))
        .plugin(FilePlugin(conversation))
        .plugin(MathBlockPlugin)
        .plugin(MathInlinePlugin)
        .parser_revision(3)
}

/// Rendered SVG, sized in its own pixels.
#[derive(Clone)]
struct Svg {
    image: Arc<Image>,
    width: f32,
    height: f32,
}

/// Entries kept per cache before it starts over.
const CACHE_LIMIT: usize = 256;

/// Renders shared by every view, so re-parses and re-renders reuse them.
type Cache<K, V> = LazyLock<Mutex<HashMap<K, V>>>;

/// Looks `key` up in `cache`, computing and remembering it when missing.
fn cached<K: Eq + std::hash::Hash + Clone, V: Clone>(
    cache: &Mutex<HashMap<K, V>>,
    key: &K,
    compute: impl FnOnce() -> V,
) -> V {
    if let Some(value) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(key) {
        return value.clone();
    }
    let value = compute();
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= CACHE_LIMIT {
        cache.clear();
    }
    cache.insert(key.clone(), value.clone());
    value
}

fn hash(value: impl std::hash::Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

// ---------------------------------------------------------------------------
// Mermaid

/// A diagram in both appearances.
struct Diagram {
    source: SharedString,
    light: Result<Svg, String>,
    dark: Result<Svg, String>,
}

/// Mermaid diagrams, which open in the image viewer in a conversation.
struct MermaidPlugin(Option<Conversation>);

/// Whether `code` is a Mermaid diagram whose closing fence has arrived.
/// `source` is the fence's Markdown source.
fn is_mermaid(code: &mdast::Code, source: &str) -> bool {
    code.lang
        .as_deref()
        .is_some_and(|lang| lang.eq_ignore_ascii_case("mermaid"))
        // While an answer streams in, an unclosed fence stays a code block
        // instead of flashing errors for half-written diagrams.
        && fence_is_closed(source)
}

impl MarkdownPlugin for MermaidPlugin {
    fn is_block(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        "mermaid"
    }

    fn parse(&self, node: &Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let Node::Code(code) = node else {
            return None;
        };
        if !is_mermaid(code, cx.node_source(node)?) {
            return None;
        }
        let diagram = mermaid(&code.value);
        let source = cx.node_source(node).unwrap_or_default().to_string();
        Some(
            MarkdownNode::new("mermaid", diagram)
                .text(code.value.clone())
                .markdown(source)
                .accessibility_label("Mermaid diagram"),
        )
    }

    fn render(&self, node: &MarkdownNode, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(diagram) = node.data::<Arc<Diagram>>() else {
            return Empty.into_any_element();
        };
        let svg = if cx.theme().is_dark() {
            &diagram.dark
        } else {
            &diagram.light
        };
        let key = hash((&*diagram.source, node.source_range().map(|r| r.start)));
        match svg {
            Ok(svg) => {
                let copy = Clipboard::new(SharedString::from(format!("mermaid-copy-{key}")))
                    .tooltip("Copy Mermaid source")
                    .value(diagram.source.clone());
                let open = self.0.clone().map(|conversation| {
                    let key = ImageKey::Mermaid(diagram.source.clone());
                    move |window: &mut Window, cx: &mut App| {
                        conversation.open(key.clone(), window, cx)
                    }
                });
                fitted_image(("mermaid", key), svg, open, window, cx)
                    .child(div().absolute().top_1().right_1().child(copy))
                    .into_any_element()
            }
            Err(error) => failed_source(
                "Couldn't render this Mermaid diagram",
                error,
                &diagram.source,
                cx,
            ),
        }
    }
}

/// Whether a fenced code block's source has its closing fence.
fn fence_is_closed(source: &str) -> bool {
    let source = source.trim_end();
    let fence: String = source
        .trim_start()
        .chars()
        .take_while(|c| matches!(c, '`' | '~'))
        .collect();
    fence.len() >= 3
        && source.contains('\n')
        && source
            .lines()
            .last()
            .is_some_and(|line| line.trim().starts_with(&fence))
}

fn mermaid(source: &str) -> Arc<Diagram> {
    static CACHE: Cache<String, Arc<Diagram>> = LazyLock::new(Default::default);
    cached(&CACHE, &source.to_string(), || {
        use merman::theme::Appearance;
        Arc::new(Diagram {
            source: source.to_string().into(),
            light: mermaid_svg(source, Appearance::Light),
            dark: mermaid_svg(source, Appearance::Dark),
        })
    })
}

/// Mermaid's colors: merman's Studio theme in the slate tones of its former
/// editor presets, on the view's own background in either appearance.
const MERMAID_THEME: &str = r##"{
    "schema_version": 2,
    "extends": "studio",
    "appearances": {
        "light": {
            "seed": {
                "canvas": "transparent",
                "surface": "#F8FAFC",
                "ink": "#0F172A",
                "accent": "#2563EB",
                "callout": "#FFF7ED"
            },
            "roles": {
                "surface.container": "#F1F5F9",
                "stroke.border": "#94A3B8",
                "stroke.connector": "#64748B",
                "stroke.guide": "#CBD5E1",
                "text.muted": "#475569",
                "text.callout": "#7C2D12"
            }
        },
        "dark": {
            "seed": {
                "canvas": "transparent",
                "surface": "#111827",
                "ink": "#E5E7EB",
                "accent": "#60A5FA",
                "callout": "#422006"
            },
            "roles": {
                "surface.container": "#1E293B",
                "stroke.border": "#475569",
                "stroke.connector": "#94A3B8",
                "stroke.guide": "#475569",
                "text.muted": "#CBD5E1",
                "text.callout": "#FEF3C7"
            }
        }
    }
}"##;

fn mermaid_svg(source: &str, appearance: merman::theme::Appearance) -> Result<Svg, String> {
    use merman::svg::SvgPipeline;
    use merman::theme::{ThemeCompiler, ThemeSelection};
    use merman::{OperationControl, RenderOutput, RenderRequest, Renderer, SvgRequest};

    let theme = ThemeCompiler::new()
        .compile_json(MERMAID_THEME.as_bytes(), Some(appearance))
        .map_err(|e| e.to_string())?;
    let request = SvgRequest::default()
        .with_native_theme(ThemeSelection::compiled(theme))
        // GPUI draws SVG images with resvg.
        .with_pipeline(SvgPipeline::resvg_safe());
    let output = Renderer::new()
        .render(RenderRequest::svg(source, OperationControl::new(), request))
        .map_err(|e| e.to_string())?;
    let RenderOutput::Svg(Some(svg)) = output else {
        return Err("No Mermaid diagram found.".into());
    };
    svg_image(svg.svg().as_bytes().to_vec())
}

/// An SVG image and its size, checked to parse.
fn svg_image(bytes: Vec<u8>) -> Result<Svg, String> {
    let tree = resvg::usvg::Tree::from_data(
        &bytes,
        &resvg::usvg::Options::default(),
        &resvg::usvg::Resolvers::default(),
    )
    .map_err(|e| e.to_string())?;
    let size = tree.size();
    if size.width() <= 0. || size.height() <= 0. {
        return Err("The diagram is empty.".into());
    }
    Ok(Svg {
        image: Arc::new(Image::from_bytes(ImageFormat::Svg, bytes)),
        width: size.width(),
        height: size.height(),
    })
}

/// `svg` at its own size, scaled down to fit the available width; clicking
/// it calls `open`.
fn fitted_image(
    id: impl Into<ElementId>,
    svg: &Svg,
    open: Option<impl Fn(&mut Window, &mut App) + 'static>,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let id = id.into();
    let available = window.use_keyed_state(id.clone(), cx, |_, _| Rc::new(Cell::new(None::<f32>)));
    let width = available.read(cx).clone();
    let scale = width.get().map_or(1., |w| (w / svg.width).min(1.));
    let measure = canvas(
        move |bounds, window, _| {
            let measured = crate::design::units(bounds.size.width);
            if width.get() != Some(measured) {
                width.set(Some(measured));
                window.refresh();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();
    let image = img(ImageSource::Image(svg.image.clone()))
        .id(id)
        .w(px(svg.width * scale))
        .h(px(svg.height * scale))
        .when_some(open, |image, open| {
            image
                .cursor_pointer()
                .on_click(move |_, window, cx| open(window, cx))
        });
    div().relative().w_full().child(measure).child(image)
}

/// The source of a diagram or formula that couldn't be drawn, and why.
fn failed_source(title: &str, error: &str, source: &str, cx: &App) -> AnyElement {
    let theme = cx.theme();
    v_flex()
        .w_full()
        .gap_1()
        .p_3()
        .rounded(theme.radius)
        .bg(theme.muted)
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!("{title}: {error}")),
        )
        .child(
            div()
                .text_sm()
                .font_family(theme.mono_font_family.clone())
                .whitespace_normal()
                .child(source.trim_end().to_string()),
        )
        .into_any_element()
}

// ---------------------------------------------------------------------------
// Images

/// The images of a paragraph that holds nothing else, as (URL, alt text).
/// Linked images and images among text are left to the text view.
fn paragraph_images(paragraph: &mdast::Paragraph) -> Option<Vec<(String, String)>> {
    let mut images = Vec::new();
    for child in &paragraph.children {
        match child {
            Node::Image(image) => images.push((image.url.clone(), image.alt.clone())),
            Node::Text(text) if text.value.trim().is_empty() => {}
            Node::Break(_) => {}
            _ => return None,
        }
    }
    (!images.is_empty()).then_some(images)
}

/// An image of an [`ImagePlugin`] paragraph. Parsing happens off the main
/// thread, so it keeps the parts of an [`ImageSource`] that can travel.
struct PictureData {
    source: Result<Resource, Arc<Image>>,
    key: SharedString,
}

impl PictureData {
    fn source(&self) -> ImageSource {
        match &self.source {
            Ok(resource) => ImageSource::Resource(resource.clone()),
            Err(image) => ImageSource::Image(image.clone()),
        }
    }
}

/// Paragraphs of nothing but images, drawn as the text view would draw them
/// but opening in the image viewer when clicked.
struct ImagePlugin(Conversation);

impl MarkdownPlugin for ImagePlugin {
    fn is_block(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        "images"
    }

    fn parse(&self, node: &Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let Node::Paragraph(paragraph) = node else {
            return None;
        };
        let images = paragraph_images(paragraph)?;
        let alt = images
            .iter()
            .map(|(_, alt)| alt.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let pictures: Vec<PictureData> = images
            .iter()
            .map(|(url, _)| PictureData {
                source: match super::image_source(&SharedUri::from(url.clone()), &self.0.cwd) {
                    ImageSource::Image(image) => Err(image),
                    ImageSource::Resource(resource) => Ok(resource),
                    _ => Ok(Resource::Uri(SharedUri::from(url.clone()))),
                },
                key: super::image_key(url, &self.0.cwd),
            })
            .collect();
        let source = cx.node_source(node).unwrap_or_default().to_string();
        Some(
            MarkdownNode::new("images", Arc::new(pictures))
                .text(alt.clone())
                .markdown(source)
                .accessibility_label(if alt.trim().is_empty() {
                    "Image".to_string()
                } else {
                    alt
                }),
        )
    }

    fn render(&self, node: &MarkdownNode, _: &mut Window, _: &mut App) -> impl IntoElement {
        let Some(pictures) = node.data::<Arc<Vec<PictureData>>>() else {
            return Empty.into_any_element();
        };
        let id = hash(node.source_range().map(|r| r.start));
        v_flex()
            .w_full()
            .items_start()
            .gap_2()
            .children(pictures.iter().enumerate().map(|(n, picture)| {
                let conversation = self.0.clone();
                let key = ImageKey::Markdown(picture.key.clone());
                let image = img(picture.source())
                    .id(SharedString::from(format!("markdown-image-{id}-{n}")))
                    .object_fit(ObjectFit::Contain)
                    .max_w(relative(1.))
                    .cursor_pointer()
                    .on_click(move |_, window, cx| conversation.open(key.clone(), window, cx));
                #[cfg(test)]
                let image = image.test_support();
                image
            }))
            .into_any_element()
    }
}

/// The images [`conversation_extensions`] makes clickable in `markdown`, in
/// document order, for the image viewer.
pub(crate) fn gallery_images(markdown: &str, cwd: &Path, dark: bool) -> Vec<GalleryImage> {
    let mut options = markdown::ParseOptions::gfm();
    options.constructs.math_text = true;
    options.constructs.math_flow = true;
    let Ok(root) = markdown::to_mdast(markdown, &options) else {
        return Vec::new();
    };
    let mut images = Vec::new();
    collect_images(&root, markdown, cwd, dark, &mut images);
    images
}

fn collect_images(node: &Node, source: &str, cwd: &Path, dark: bool, out: &mut Vec<GalleryImage>) {
    match node {
        Node::Paragraph(paragraph) => {
            for (url, alt) in paragraph_images(paragraph).unwrap_or_default() {
                out.push(super::gallery_image(&url, &alt, cwd));
            }
        }
        Node::Code(code) => {
            let fence = node
                .position()
                .and_then(|p| source.get(p.start.offset..p.end.offset))
                .unwrap_or_default();
            if is_mermaid(code, fence) {
                out.extend(mermaid_image(&code.value, dark));
            }
        }
        _ => {
            for child in node.children().into_iter().flatten() {
                collect_images(child, source, cwd, dark, out);
            }
        }
    }
}

/// A rendered Mermaid diagram, for the image viewer.
fn mermaid_image(source: &str, dark: bool) -> Option<GalleryImage> {
    let diagram = mermaid(source);
    let svg = if dark { &diagram.dark } else { &diagram.light };
    let svg = svg.as_ref().ok()?;
    Some(GalleryImage {
        source: ImageSource::Image(svg.image.clone()),
        key: ImageKey::Mermaid(diagram.source.clone()),
        label: "Mermaid diagram".into(),
        size: Some(size(svg.width, svg.height)),
        open: None,
        vector: true,
    })
}

// ---------------------------------------------------------------------------
// Files

/// Longest path drawn in one piece, which can't break across lines.
const MAX_PATH: usize = 60;

struct FileData {
    file: FileRef,
    /// What the path reads, or the link's words.
    shown: SharedString,
    link: Option<SharedString>,
}

/// Paths in inline code and links to files of a conversation, which show the
/// file on hover and open it in the canvas.
struct FilePlugin(Conversation);

impl FilePlugin {
    fn file(&self, node: &Node) -> Option<FileData> {
        match node {
            Node::InlineCode(code) => {
                let file = FileRef::parse(&code.value)?;
                // Agents like whole paths, which rarely fit a line.
                let shown = match code.value.len() > MAX_PATH {
                    true => display_path(&code.value, &self.0.cwd),
                    false => &code.value,
                };
                (shown.len() <= MAX_PATH).then(|| FileData {
                    file,
                    shown: shown.to_string().into(),
                    link: None,
                })
            }
            Node::Link(link) => {
                let file = FileRef::parse_link(&link.url)?;
                let words = link.children.iter().map(|child| match child {
                    Node::Text(text) => Some(text.value.as_str()),
                    Node::InlineCode(code) => Some(code.value.as_str()),
                    _ => None,
                });
                let shown = words.collect::<Option<String>>()?;
                (shown.len() <= MAX_PATH && !shown.trim().is_empty()).then(|| FileData {
                    file,
                    shown: shown.into(),
                    link: Some(link.url.clone().into()),
                })
            }
            _ => None,
        }
    }
}

impl MarkdownPlugin for FilePlugin {
    fn name(&self) -> &str {
        "file"
    }

    fn parse(&self, node: &Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let data = self.file(node)?;
        let source = cx.node_source(node).unwrap_or_default().to_string();
        let shown = data.shown.clone();
        Some(MarkdownNode::new("file", data).text(shown).markdown(source))
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        context: &InlineRenderContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<InlineElement> {
        let data = node.data::<FileData>()?;
        let source = node.source_range();
        let id = format!("file-{}", source.clone().map_or(0, |range| range.start));
        let theme = cx.theme().clone();
        let brand = crate::design::brand(cx);
        let search = self.0.session.upgrade().and_then(|session| {
            let session = session.read(cx);
            session.inline_search(&data.shown, source)
        });
        let marks =
            search.map_or_else(Vec::new, |search| search_marks(&search, 0, &data.shown, cx));
        let text = StyledText::new(data.shown.clone()).with_highlights(marks);
        let path = PathText {
            file: data.file.clone(),
            cwd: self.0.cwd.clone(),
            session: self.0.session.clone(),
            link: data.link.clone(),
        };
        let (accent, soft) = (brand.accent_text, brand.accent_soft);
        // As the text view draws inline code: smaller, in a box around the
        // capitals' height. A link is text like any other.
        let font_size = context.font_size() * if data.link.is_some() { 1. } else { 0.875 };
        let mut font = context.text_style().font();
        if data.link.is_none() {
            font.family = theme.mono_font_family.clone();
        }
        let metrics = window.text_system();
        let font = metrics.resolve_font(&font);
        let cap = metrics.cap_height(font, font_size);
        let (ascent, descent) = (
            metrics.ascent(font, font_size),
            // Some fonts count it as negative.
            metrics.descent(font, font_size).abs(),
        );
        let (height, baseline) = match data.link.is_some() {
            true => (ascent + descent, ascent),
            false => {
                let around = font_size * 0.125 + descent / 2.;
                (cap + around * 2., around + cap)
            }
        };
        let draw = |found: bool, d: Stateful<Div>| {
            let line = div()
                .relative()
                .top(baseline - (height + ascent - descent) / 2.)
                .whitespace_nowrap()
                .text_size(font_size)
                .line_height(height)
                .child(text);
            let d = d.h(height).rounded(px(4.)).child(line);
            let d = match data.link.is_some() {
                true => d.text_color(theme.link).underline(),
                false => d
                    .px(px(4.))
                    .bg(theme.muted)
                    .font_family(theme.mono_font_family.clone()),
            };
            d.when(found, |d| d.hover(|d| d.bg(soft).text_color(accent)))
        };
        let element = path.render(id.into(), draw, window, cx);
        Some(InlineElement::new(element).with_baseline(baseline))
    }
}

// ---------------------------------------------------------------------------
// Math

/// A laid-out formula, in em units of the surrounding text.
struct Formula {
    /// SVG whose glyph fill is [`FILL_SENTINEL`].
    svg: String,
    width: f32,
    height: f32,
    depth: f32,
}

/// Math is drawn a little larger than the text around it, as KaTeX does.
const MATH_SCALE: f32 = 1.15;
/// Em size the SVG is drawn at; GPUI rasterises it at twice that.
const MATH_EM_PT: i64 = 24;
/// The fill the formula is laid out with, swapped for the text colour.
const FILL_SENTINEL: (u8, u8, u8) = (1, 2, 3);

struct MathData {
    tex: SharedString,
    formula: Result<Arc<Formula>, String>,
}

fn math(tex: &str, display: bool) -> Result<Arc<Formula>, String> {
    static FONT: LazyLock<Result<latex_rust::MathFont, String>> =
        LazyLock::new(|| latex_rust::MathFont::stix_two_math().map_err(|e| e.to_string()));
    static CACHE: Cache<(String, bool), Result<Arc<Formula>, String>> =
        LazyLock::new(Default::default);
    cached(&CACHE, &(tex.to_string(), display), || {
        let font = FONT.as_ref().map_err(Clone::clone)?;
        let ast = latex_rust::parse(tex).map_err(|e| e.to_string())?;
        let style = if display {
            latex_rust::MathStyle::Display
        } else {
            latex_rust::MathStyle::Text
        };
        let em = latex_rust::Dim::from_i64(MATH_EM_PT);
        let tree = latex_rust::layout_with_em_size_pt(&ast, font, style, &em)
            .map_err(|e| e.to_string())?;
        let mut options = latex_rust::SvgOptions::new();
        options.font_size_pt = em;
        let (r, g, b) = FILL_SENTINEL;
        options.color = latex_rust::Color::rgb(r, g, b);
        let svg = latex_rust::render_svg(&tree, font, &options).map_err(|e| e.to_string())?;
        let (width, height, depth) = (
            dim(&tree.width),
            dim(&tree.height),
            dim(&tree.depth).max(0.),
        );
        if width <= 0. || height + depth <= 0. {
            return Err("The formula is empty.".into());
        }
        Ok(Arc::new(Formula {
            svg,
            width,
            height,
            depth,
        }))
    })
}

fn dim(value: &latex_rust::Dim) -> f32 {
    value
        .as_ratio()
        .map(|(n, d)| (n as f64 / d as f64) as f32)
        .unwrap_or_else(|| value.to_dec_string().parse().unwrap_or(0.))
}

impl Formula {
    /// The formula drawn in `color`.
    fn image(&self, color: Hsla) -> Arc<Image> {
        static CACHE: Cache<(u64, u32), Arc<Image>> = LazyLock::new(Default::default);
        let rgba = color.to_rgb();
        let packed = u32::from(rgba);
        cached(&CACHE, &(hash(&self.svg), packed), || {
            let (r, g, b) = FILL_SENTINEL;
            let sentinel = format!("fill=\"#{r:02x}{g:02x}{b:02x}\"");
            let fill = format!(
                "fill=\"#{:06x}\" fill-opacity=\"{}\"",
                packed >> 8,
                rgba.a.clamp(0., 1.)
            );
            let svg = self.svg.replace(&sentinel, &fill);
            Arc::new(Image::from_bytes(ImageFormat::Svg, svg.into_bytes()))
        })
    }
}

/// `$$…$$` blocks and ```` ```math ```` fences.
struct MathBlockPlugin;

impl MarkdownPlugin for MathBlockPlugin {
    fn is_block(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        "math_block"
    }

    fn parse(&self, node: &Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let tex = match node {
            Node::Math(math) => &math.value,
            Node::Code(code)
                if code
                    .lang
                    .as_deref()
                    .is_some_and(|lang| lang.eq_ignore_ascii_case("math"))
                    && fence_is_closed(cx.node_source(node)?) =>
            {
                &code.value
            }
            _ => return None,
        };
        if tex.trim().is_empty() {
            return None;
        }
        let source = cx.node_source(node).unwrap_or_default().to_string();
        Some(
            MarkdownNode::new(
                "math_block",
                MathData {
                    tex: tex.clone().into(),
                    formula: math(tex, true),
                },
            )
            .text(tex.clone())
            .markdown(source),
        )
    }

    fn render(&self, node: &MarkdownNode, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(data) = node.data::<MathData>() else {
            return Empty.into_any_element();
        };
        let formula = match &data.formula {
            Ok(formula) => formula,
            Err(error) => {
                return failed_source("Couldn't render this formula", error, &data.tex, cx);
            }
        };
        let em = f32::from(window.text_style().font_size.to_pixels(window.rem_size())) * MATH_SCALE;
        let key = hash((&*data.tex, node.source_range().map(|r| r.start)));
        div()
            .id(("math-block", key))
            .w_full()
            .py_1()
            .overflow_x_scroll()
            .child(
                h_flex().min_w_full().justify_center().child(
                    img(ImageSource::Image(formula.image(cx.theme().foreground)))
                        .flex_shrink_0()
                        .w(gpui_kit::px(formula.width * em))
                        .h(gpui_kit::px((formula.height + formula.depth) * em)),
                ),
            )
            .into_any_element()
    }
}

/// `$…$` inside a line of text.
struct MathInlinePlugin;

impl MarkdownPlugin for MathInlinePlugin {
    fn name(&self) -> &str {
        "math_inline"
    }

    fn parse(&self, node: &Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let Node::InlineMath(math_node) = node else {
            return None;
        };
        let tex = &math_node.value;
        let end = node.position()?.end.offset;
        let next = cx.source().get(end..).and_then(|rest| rest.chars().next());
        if !looks_like_math(tex, next) {
            return None;
        }
        let source = cx.node_source(node).unwrap_or_default().to_string();
        Some(
            MarkdownNode::new(
                "math_inline",
                MathData {
                    tex: tex.clone().into(),
                    formula: math(tex, false),
                },
            )
            // Copied and read out as the TeX it was written in.
            .text(source.clone())
            .markdown(source),
        )
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        context: &InlineRenderContext,
        _: &mut Window,
        _: &mut App,
    ) -> Option<InlineElement> {
        // A formula that can't be drawn shows its source as text.
        let formula = node.data::<MathData>()?.formula.as_ref().ok()?;
        let em = f32::from(context.font_size()) * MATH_SCALE;
        let image = formula.image(context.text_style().color);
        Some(
            InlineElement::new(
                img(ImageSource::Image(image))
                    .flex_shrink_0()
                    .w(gpui_kit::px(formula.width * em))
                    .h(gpui_kit::px((formula.height + formula.depth) * em)),
            )
            .with_baseline(gpui_kit::px(formula.height * em)),
        )
    }
}

/// Whether `$tex$` is math rather than prose with two prices in it, by
/// GitHub's rules: no space just inside the dollars and no digit right after.
fn looks_like_math(tex: &str, next: Option<char>) -> bool {
    !tex.is_empty()
        && !tex.starts_with(char::is_whitespace)
        && !tex.ends_with(char::is_whitespace)
        && !next.is_some_and(|c| c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn closed_fences() {
        assert!(fence_is_closed("```mermaid\ngraph TD\n```"));
        assert!(fence_is_closed("~~~~mermaid\ngraph TD\n~~~~\n"));
        assert!(!fence_is_closed("```mermaid\ngraph TD\n"));
        assert!(!fence_is_closed("```mermaid"));
    }

    #[::core::prelude::v1::test]
    fn claims_only_paragraphs_of_images() {
        let options = markdown::ParseOptions::gfm();
        let paragraph = |source: &str| {
            let root = markdown::to_mdast(source, &options).unwrap();
            match &root.children().unwrap()[0] {
                Node::Paragraph(paragraph) => paragraph_images(paragraph),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(
            paragraph("![a](a.png)\n![b](b.png)"),
            Some(vec![
                ("a.png".to_string(), "a".to_string()),
                ("b.png".to_string(), "b".to_string())
            ])
        );
        assert_eq!(paragraph("See ![a](a.png) here"), None);
        assert_eq!(paragraph("[![a](a.png)](https://example.com)"), None);
        assert_eq!(paragraph("Just text"), None);
    }

    #[::core::prelude::v1::test]
    fn finds_a_documents_images_in_order() {
        let markdown = "Intro ![inline](skip.png)\n\n\
            [![linked](skip.png)](https://example.com)\n\n\
            - ![listed](docs/one.png)\n\n\
            ```mermaid\nflowchart TD\n  A --> B\n```\n\n\
            ```mermaid\nflowchart TD\n  A --> B\n\n\
            ";
        let images = gallery_images(markdown, Path::new("/repo"), false);
        let keys: Vec<_> = images.iter().map(|image| image.key.clone()).collect();
        assert_eq!(
            keys,
            [
                ImageKey::Markdown("/repo/docs/one.png".into()),
                ImageKey::Mermaid("flowchart TD\n  A --> B".into()),
            ]
        );
        assert_eq!(images[0].label.as_ref(), "listed");
        assert!(images[1].vector && images[1].size.is_some());
    }

    #[::core::prelude::v1::test]
    fn prices_are_not_math() {
        assert!(looks_like_math("x^2", None));
        assert!(looks_like_math("a", Some('.')));
        assert!(!looks_like_math("5 and ", None));
        assert!(!looks_like_math(" x", None));
        assert!(!looks_like_math("x", Some('1')));
        assert!(!looks_like_math("", None));
    }

    #[::core::prelude::v1::test]
    fn renders_mermaid_in_both_appearances() {
        let diagram = mermaid("flowchart TD\n  A[Start] --> B[Done]\n");
        for svg in [&diagram.light, &diagram.dark] {
            let svg = svg.as_ref().unwrap();
            assert!(svg.width > 0. && svg.height > 0.);
        }
        let sequence = mermaid("sequenceDiagram\n  Alice->>Bob: Hi\n");
        assert!(sequence.light.is_ok());
    }

    #[::core::prelude::v1::test]
    fn reports_broken_mermaid() {
        let diagram = mermaid("flowchart TD\n  A -->\n  [[[\n");
        assert!(diagram.light.is_err());
    }

    #[::core::prelude::v1::test]
    fn lays_out_math() {
        let fraction = math(r"\frac{a}{b}", true).unwrap();
        assert!(fraction.width > 0. && fraction.height > 0. && fraction.depth > 0.);
        let (r, g, b) = FILL_SENTINEL;
        assert!(
            fraction
                .svg
                .contains(&format!("fill=\"#{r:02x}{g:02x}{b:02x}\""))
        );
        assert!(math(r"e^{i\pi}+1=0", false).is_ok());
        assert!(math(r"\begin{aligned}a&=b\\c&=d\end{aligned}", true).is_ok());
        assert!(math(r"\frac{a}{", false).is_err());
        assert!(math(r"\notacommand", false).is_err());
    }
}
