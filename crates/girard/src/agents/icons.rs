//! Renders SVG icons safely to cached PNGs.
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, ensure};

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
