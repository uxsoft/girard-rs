//! Markdown as the agent writes it: images from the project, the web or
//! inline data, copyable code blocks, links to files in the project, Mermaid
//! diagrams and LaTeX math.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use gpui_kit::base::{MarkdownExtensions, SelectionFormat, TextView, TextViewState};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::*;

use crate::image_viewer::{self, GalleryImage, ImageKey, OpenTarget};

mod rich;

pub(crate) use rich::{Conversation, conversation_extensions, gallery_images};

/// A selectable Markdown view whose relative image and file links resolve
/// against `cwd`.
pub fn markdown(id: impl Into<ElementId>, text: impl Into<SharedString>, cwd: &Path) -> TextView {
    rich_view(TextView::markdown(id, text), cwd, rich::extensions())
}

/// [`markdown`] with a conversation's [`conversation_extensions`].
pub fn conversation_markdown(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    cwd: &Path,
    extensions: &MarkdownExtensions,
) -> TextView {
    rich_view(TextView::markdown(id, text), cwd, extensions.clone())
}

/// A conversation's Markdown in a text view state the caller owns and keeps
/// updated.
pub fn markdown_view(
    state: &Entity<TextViewState>,
    cwd: &Path,
    extensions: &MarkdownExtensions,
) -> TextView {
    rich_view(TextView::new(state), cwd, extensions.clone())
}

/// A selectable view of `view`'s text, for text shown as it was written.
pub fn plain_view(view: TextView) -> TextView {
    view.markdown_extensions(zoomed(MarkdownExtensions::default()))
        .selectable(true)
}

/// `extensions`, telling a view to lay its text out again once the interface
/// zoomed: it keeps laid-out text by its size in rems, which zooming doesn't
/// change, and lets go of it when it parses again.
fn zoomed(extensions: MarkdownExtensions) -> MarkdownExtensions {
    match crate::design::percent() {
        100 => extensions,
        percent => extensions.parser_revision(1000 + u64::from(percent)),
    }
}

fn rich_view(view: TextView, cwd: &Path, extensions: MarkdownExtensions) -> TextView {
    let images = cwd.to_path_buf();
    let links = cwd.to_path_buf();
    view.markdown_extensions(zoomed(extensions))
        .selectable(true)
        // Copied as Markdown, with HTML beside it (see `crate::rich_copy`).
        .selection_format(SelectionFormat::Source)
        .image_source(move |url| image_source(url, &images))
        .code_block_actions(|block, _, _| {
            Clipboard::new("copy")
                .tooltip("Copy code")
                .value(block.code())
        })
        .on_link_click(move |url, _, _, cx| open_link(url, &links, cx))
}

/// Markdown that renders `text` exactly as typed: punctuation escaped, line
/// breaks kept, and indentation that can't turn into a code block.
pub fn plain_text_markdown(text: &str) -> String {
    text.lines()
        .map(|line| {
            let indent = line.len() - line.trim_start_matches(' ').len();
            let mut out = "\u{a0}".repeat(indent);
            for c in line[indent..].chars() {
                if c.is_ascii_punctuation() {
                    out.push('\\');
                }
                out.push(c);
            }
            out
        })
        .collect::<Vec<_>>()
        // A trailing backslash is a hard line break.
        .join("\\\n")
}

pub(crate) fn is_url(s: &str) -> bool {
    s.split_once(':').is_some_and(|(scheme, rest)| {
        scheme.len() > 1
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
            && (rest.starts_with("//") || matches!(scheme, "mailto" | "tel" | "data"))
    })
}

/// The file a link or image refers to: `file://` URLs, `~/…`, absolute paths
/// and paths relative to `cwd`.
pub(crate) fn local_path(link: &str, cwd: &Path) -> Option<PathBuf> {
    let path = match link.strip_prefix("file://") {
        // `#` starts the URL's fragment; `%23` is a `#` in the name.
        Some(url) => {
            let path = url.split_once('#').map_or(url, |(path, _)| path);
            percent_encoding::percent_decode_str(path)
                .decode_utf8()
                .ok()?
        }
        None if is_url(link) => return None,
        // Drop a `#L12`-style anchor, unless the file's name has the `#`.
        None => match link.rsplit_once('#') {
            Some((path, _)) if !resolve(link, cwd)?.exists() => path.into(),
            _ => link.into(),
        },
    };
    resolve(&path, cwd)
}

/// `path`, with `~/` as the home folder and relative to `cwd`.
fn resolve(path: &str, cwd: &Path) -> Option<PathBuf> {
    let path = match path.strip_prefix("~/") {
        Some(rest) => dirs::home_dir()?.join(rest),
        None => PathBuf::from(path),
    };
    Some(if path.is_absolute() {
        path
    } else {
        cwd.join(path)
    })
}

fn image_source(url: &SharedUri, cwd: &Path) -> ImageSource {
    if let Some(image) = data_url_image(url) {
        return ImageSource::Image(image);
    }
    match local_path(url, cwd) {
        Some(path) => ImageSource::Resource(Resource::Path(path.into())),
        None => ImageSource::Resource(Resource::Uri(url.clone())),
    }
}

/// What identifies the image at `url` in the image viewer: its file, or the
/// URL itself.
fn image_key(url: &str, cwd: &Path) -> SharedString {
    match local_path(url, cwd) {
        Some(path) => path.display().to_string().into(),
        None => url.to_string().into(),
    }
}

/// The Markdown image `![alt](url)` for the image viewer.
fn gallery_image(url: &str, alt: &str, cwd: &Path) -> GalleryImage {
    let source = image_source(&SharedUri::from(url.to_string()), cwd);
    let key = ImageKey::Markdown(image_key(url, cwd));
    let path = local_path(url, cwd);
    let (size, vector) = match (&path, &source) {
        (Some(path), _) => (image_viewer::file_size(path), image_viewer::is_svg(path)),
        (None, ImageSource::Image(image)) => (
            image_viewer::bytes_size(image.bytes()),
            image.format() == ImageFormat::Svg,
        ),
        // Fetched by GPUI, which keeps the size to itself.
        (None, _) => (None, url.to_ascii_lowercase().ends_with(".svg")),
    };
    let label = if !alt.trim().is_empty() {
        alt.trim().into()
    } else if let Some(path) = &path {
        image_viewer::file_label(path)
    } else if url.starts_with("data:") {
        "Image".into()
    } else {
        url.to_string().into()
    };
    let open = match path {
        Some(path) => Some(OpenTarget::Path(path)),
        None if !url.starts_with("data:") => Some(OpenTarget::Url(url.to_string().into())),
        None => None,
    };
    GalleryImage {
        source,
        key,
        label,
        size,
        open,
        vector,
    }
}

/// Decodes a `data:image/png;base64,…` URL. Images ask on every draw, so
/// the last few decoded are kept, found by comparing URLs: cheaper than
/// hashing them, as different ones mostly differ in length or early on.
fn data_url_image(url: &str) -> Option<Arc<Image>> {
    static DECODED: std::sync::Mutex<Vec<(Arc<str>, Arc<Image>)>> =
        std::sync::Mutex::new(Vec::new());
    const KEPT: usize = 32;
    if !url.starts_with("data:") {
        return None;
    }
    let mut decoded = DECODED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(ix) = decoded.iter().position(|(k, _)| **k == *url) {
        let entry = decoded.remove(ix);
        let image = entry.1.clone();
        decoded.push(entry);
        return Some(image);
    }
    let image = decode_data_url(url)?;
    if decoded.len() >= KEPT {
        decoded.remove(0);
    }
    decoded.push((url.into(), image.clone()));
    Some(image)
}

fn decode_data_url(url: &str) -> Option<Arc<Image>> {
    let (meta, data) = url.strip_prefix("data:")?.split_once(',')?;
    let mime = meta.strip_suffix(";base64")?;
    let format = ImageFormat::from_mime_type(mime)?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.trim())
        .ok()?;
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

/// Desktop launchers accept filenames, without editor line/column suffixes.
fn local_link_path(link: &str, cwd: &Path) -> Option<PathBuf> {
    let path = local_path(link, cwd)?;
    // A literal filename containing colons still takes precedence.
    if path.exists() {
        return Some(path);
    }
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return Some(path);
    };
    let mut filename = name;
    for _ in 0..2 {
        let Some((prefix, suffix)) = filename.rsplit_once(':') else {
            break;
        };
        if prefix.is_empty() || suffix.is_empty() || !suffix.bytes().all(|c| c.is_ascii_digit()) {
            break;
        }
        filename = prefix;
    }
    Some(path.with_file_name(filename))
}

pub(crate) fn open_link(link: &str, cwd: &Path, cx: &mut App) {
    match local_link_path(link, cwd) {
        Some(path) => crate::launch::open_url(path),
        None => cx.open_url(link),
    }
}

#[cfg(test)]
mod tests {
    use super::{data_url_image, is_url, local_link_path, local_path, plain_text_markdown};

    #[test]
    fn file_links_drop_editor_locations() {
        let cwd = Path::new("/repo");
        for link in [
            "README.md:18",
            "/repo/README.md:18:4",
            "file:///repo/README.md:18#L18",
        ] {
            assert_eq!(
                local_link_path(link, cwd),
                Some(PathBuf::from("/repo/README.md"))
            );
        }
        assert_eq!(
            local_link_path("notes:today.md", cwd),
            Some(cwd.join("notes:today.md"))
        );
        assert_eq!(local_link_path("https://example.com:8080/a:18", cwd), None);
        assert_eq!(
            local_path("chart.png:18", cwd),
            Some(cwd.join("chart.png:18"))
        );
    }

    #[test]
    fn file_links_preserve_existing_colon_filenames() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("notes:18");
        std::fs::write(&path, "notes").unwrap();
        assert_eq!(local_link_path("notes:18", directory.path()), Some(path));
    }

    #[test]
    fn escapes_plain_text() {
        assert_eq!(plain_text_markdown("# not *bold*"), r"\# not \*bold\*");
        assert_eq!(plain_text_markdown("a\nb"), "a\\\nb");
        assert_eq!(
            plain_text_markdown("    code"),
            "\u{a0}\u{a0}\u{a0}\u{a0}code"
        );
    }
    use std::path::{Path, PathBuf};

    #[test]
    fn tells_urls_from_paths() {
        assert!(is_url("https://example.com/a.png"));
        assert!(is_url("mailto:me@example.com"));
        assert!(!is_url("src/main.rs"));
        assert!(!is_url("C:\\code\\a.png"));
    }

    #[test]
    fn resolves_local_paths() {
        let cwd = Path::new("/repo");
        assert_eq!(
            local_path("docs/chart.png", cwd),
            Some(PathBuf::from("/repo/docs/chart.png"))
        );
        assert_eq!(
            local_path("src/main.rs#L12", cwd),
            Some(PathBuf::from("/repo/src/main.rs"))
        );
        assert_eq!(
            local_path("file:///tmp/out.png", cwd),
            Some(PathBuf::from("/tmp/out.png"))
        );
        assert_eq!(local_path("https://example.com/a.png", cwd), None);
    }

    #[test]
    fn decodes_file_urls() {
        let cwd = Path::new("/repo");
        assert_eq!(
            local_path("file:///tmp/my%20chart.png", cwd),
            Some(PathBuf::from("/tmp/my chart.png"))
        );
        assert_eq!(
            local_path("file:///tmp/a%23b.png#x", cwd),
            Some(PathBuf::from("/tmp/a#b.png"))
        );
        assert_eq!(local_path("file:///tmp/%FF.png", cwd), None);
    }

    #[test]
    fn keeps_a_hash_that_names_an_existing_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("notes#1.md");
        std::fs::write(&path, "notes").unwrap();
        assert_eq!(local_path("notes#1.md", directory.path()), Some(path));
        assert_eq!(
            local_path("notes#2.md", directory.path()),
            Some(directory.path().join("notes"))
        );
    }

    #[test]
    fn decoded_data_urls_are_kept() {
        // A 1×1 transparent PNG.
        let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
        let first = data_url_image(png).unwrap();
        let again = data_url_image(&String::from_iter(png.chars())).unwrap();
        assert!(std::sync::Arc::ptr_eq(&first, &again));
        let other = data_url_image(&png.replace("60e6", "60e7")).unwrap();
        assert!(!std::sync::Arc::ptr_eq(&first, &other));
        assert!(data_url_image("https://example.com/a.png").is_none());
    }
}
