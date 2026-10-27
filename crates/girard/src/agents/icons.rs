//! Icons from SVG or PNG files, as agents and projects have: validated,
//! kept as `icon.svg` or `icon.png` in their folder, and shown from PNGs
//! cached by content. SVGs are rendered safely.
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, ensure};

use crate::store;

/// Not `agent-icons`, which older versions used for another icon cache.
const ICON_CACHE: &str = "agent-preset-icons";
/// Largest PNG icon, in bytes.
pub const MAX_PNG_BYTES: usize = 1024 * 1024;
pub(crate) const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconKind {
    Svg,
    Png,
}

impl IconKind {
    fn file(self) -> &'static str {
        match self {
            Self::Svg => "icon.svg",
            Self::Png => "icon.png",
        }
    }
}

/// A validated icon, ready to be written to a folder.
#[derive(Clone, Debug, PartialEq)]
pub struct Icon {
    pub kind: IconKind,
    pub bytes: Vec<u8>,
}

impl Icon {
    /// Reads and validates the SVG or PNG at `path`.
    pub fn read(path: &Path) -> Result<Self> {
        let meta = std::fs::metadata(path).context("Can't read the image")?;
        ensure!(meta.is_file(), "Choose an SVG or PNG file.");
        ensure!(
            meta.len() as usize <= MAX_PNG_BYTES,
            "Icons are limited to {} KiB.",
            MAX_PNG_BYTES / 1024
        );
        Self::from_bytes(std::fs::read(path).context("Can't read the image")?)
    }

    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self> {
        let icon = if bytes.starts_with(PNG_MAGIC) {
            Self {
                kind: IconKind::Png,
                bytes,
            }
        } else {
            Self {
                kind: IconKind::Svg,
                bytes,
            }
        };
        icon.preview()?;
        Ok(icon)
    }

    /// A cached PNG of the icon; errors if it is invalid.
    pub fn preview(&self) -> Result<PathBuf> {
        let cache = store::data_dir().join(ICON_CACHE);
        match self.kind {
            IconKind::Svg => cache_icon(&self.bytes, &cache),
            IconKind::Png => cache_png(&self.bytes, &cache),
        }
    }
}

/// Copies a valid PNG under `cache`, named by its content, so a replaced
/// icon never shows a stale image.
fn cache_png(bytes: &[u8], cache: &Path) -> Result<PathBuf> {
    ensure!(
        bytes.len() <= MAX_PNG_BYTES,
        "PNG icons are limited to {} KiB.",
        MAX_PNG_BYTES / 1024
    );
    ensure!(bytes.starts_with(PNG_MAGIC), "Not a PNG image.");
    let size = imagesize::blob_size(bytes).context("Unreadable PNG")?;
    ensure!(
        size.width > 0 && size.height > 0 && size.width <= 4096 && size.height <= 4096,
        "PNG dimensions must be between 1 and 4096 pixels."
    );
    let mut hash = DefaultHasher::new();
    bytes.hash(&mut hash);
    let path = cache.join(format!("{:016x}.png", hash.finish()));
    if !path.exists() {
        std::fs::create_dir_all(cache)?;
        let tmp = cache.join(format!("{}.tmp", uuid::Uuid::new_v4()));
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, &path)?;
    }
    Ok(path)
}

/// What saving does to an icon.
#[derive(Clone, Debug, PartialEq)]
pub enum IconChange {
    Keep,
    Set(Icon),
    Remove,
}

/// The cached PNG of `folder`'s icon, or why it can't be shown.
pub(crate) fn read_folder_icon(folder: &Path) -> (Option<PathBuf>, Option<String>) {
    for kind in [IconKind::Svg, IconKind::Png] {
        let file = folder.join(kind.file());
        if !file.is_file() {
            continue;
        }
        return match Icon::read(&file).and_then(|i| {
            ensure!(i.kind == kind, "{} has the wrong format", kind.file());
            i.preview()
        }) {
            Ok(path) => (Some(path), None),
            Err(err) => (None, Some(format!("{err:#}"))),
        };
    }
    (None, None)
}

/// Applies `icon` to `folder`: replaces or removes its icon file.
pub(crate) fn write_folder_icon(folder: &Path, icon: &IconChange) -> Result<()> {
    if *icon == IconChange::Keep {
        return Ok(());
    }
    for kind in [IconKind::Svg, IconKind::Png] {
        let file = folder.join(kind.file());
        if file.exists() {
            std::fs::remove_file(&file).with_context(|| format!("Removing {}", kind.file()))?;
        }
    }
    if let IconChange::Set(icon) = icon {
        store::write_atomic(&folder.join(icon.kind.file()), &icon.bytes)?;
    }
    Ok(())
}

/// No script execution, local-file loading, network resources, or embedded images.
pub fn render_icon(bytes: &[u8]) -> Result<Vec<u8>> {
    ensure!(
        bytes.len() <= 256 * 1024,
        "SVG icons are limited to 256 KiB."
    );
    let options = resvg::usvg::Options {
        image_href_resolver: resvg::usvg::ImageHrefResolver {
            resolve_string: Box::new(|_, _| None),
            resolve_data: Box::new(|_, _, _| None),
        },
        ..Default::default()
    };
    let tree = resvg::usvg::Tree::from_data(bytes, &options).context("Unreadable SVG")?;
    let size = tree.size();
    ensure!(
        size.width() <= 4096. && size.height() <= 4096.,
        "SVG dimensions exceed 4096 pixels."
    );
    let mut pixmap = resvg::tiny_skia::Pixmap::new(96, 96).context("Allocating icon")?;
    let scale = (96. / size.width()).min(96. / size.height());
    let transform = resvg::tiny_skia::Transform::from_translate(
        (96. - size.width() * scale) / 2.,
        (96. - size.height() * scale) / 2.,
    )
    .pre_scale(scale, scale);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    pixmap.encode_png().context("Encoding SVG preview")
}

/// Renders `bytes` to a PNG under `cache`, named by its content.
pub(crate) fn cache_icon(bytes: &[u8], cache: &Path) -> Result<PathBuf> {
    let mut hash = DefaultHasher::new();
    bytes.hash(&mut hash);
    let path = cache.join(format!("{:016x}.png", hash.finish()));
    if !path.exists() {
        let png = render_icon(bytes)?;
        std::fs::create_dir_all(cache)?;
        let tmp = cache.join(format!("{}.tmp", uuid::Uuid::new_v4()));
        std::fs::write(&tmp, png)?;
        std::fs::rename(&tmp, &path)?;
    }
    Ok(path)
}
