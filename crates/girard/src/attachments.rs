//! Turns pasted, dropped and picked files into message attachments.
//!
//! Pictures are copied under the images directory in a format and size every
//! model accepts; anything else stays where it is and is passed by path.

use std::path::Path;

use anyhow::{Context as _, Result};
use gpui_kit::{ClipboardEntry, ClipboardItem};

use crate::store::{self, SavedAttachment, SavedImage};

/// Most attachments one message can carry.
pub const MAX_ATTACHMENTS: usize = 20;

/// Longest edge, in pixels, of a picture sent to the model.
const MAX_EDGE: u32 = 2000;
/// Largest encoded picture sent to the model (Anthropic's limit is 5 MB of
/// base64, i.e. 3.75 MB of bytes).
const MAX_IMAGE_BYTES: usize = 3_750_000;
/// Larger picture files are attached by path rather than decoded.
const MAX_SOURCE_BYTES: u64 = 30_000_000;

const IMAGE_EXTENSIONS: [&str; 8] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff"];

/// What a paste brings besides text.
pub enum Payload {
    Paths(Vec<std::path::PathBuf>),
    Images(Vec<gpui_kit::Image>),
}

/// The files or pictures on the clipboard, or `None` for a plain text paste.
pub fn clipboard_payload(item: &ClipboardItem) -> Option<Payload> {
    let paths: Vec<_> = item
        .entries()
        .iter()
        .filter_map(|e| match e {
            ClipboardEntry::ExternalPaths(paths) => Some(paths.paths().to_vec()),
            _ => None,
        })
        .flatten()
        .collect();
    if !paths.is_empty() {
        return Some(Payload::Paths(paths));
    }
    let images: Vec<_> = item
        .entries()
        .iter()
        .filter_map(|e| match e {
            ClipboardEntry::Image(image) => Some(image.clone()),
            _ => None,
        })
        .collect();
    (!images.is_empty()).then_some(Payload::Images(images))
}

/// An attachment for `path`: a prepared copy of a picture, otherwise the
/// path itself.
pub fn import_path(path: &Path) -> SavedAttachment {
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let is_image = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| IMAGE_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()));
    let small = std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= MAX_SOURCE_BYTES);
    if is_image && small {
        match std::fs::read(&path)
            .context("Unreadable file")
            .and_then(|bytes| prepare_image(&bytes))
        {
            Ok(image) => return SavedAttachment::Image(image),
            Err(e) => tracing::info!("attaching {} by path: {e:#}", path.display()),
        }
    }
    SavedAttachment::File { path }
}

pub fn import_clipboard_image(image: &gpui_kit::Image) -> Result<SavedAttachment> {
    prepare_image(&image.bytes).map(SavedAttachment::Image)
}

/// Saves `bytes` as a PNG, JPEG, GIF or WebP no larger than [`MAX_EDGE`] and
/// [`MAX_IMAGE_BYTES`], converting and scaling it down when needed.
pub fn prepare_image(bytes: &[u8]) -> Result<SavedImage> {
    use image::ImageFormat as F;

    let format = image::guess_format(bytes).context("Not a picture")?;
    let ext = match format {
        F::Png => Some("png"),
        F::Jpeg => Some("jpg"),
        F::Gif => Some("gif"),
        F::WebP => Some("webp"),
        _ => None,
    };
    let size = imagesize::blob_size(bytes).ok();
    let fits = size.is_some_and(|s| s.width.max(s.height) <= MAX_EDGE as usize);
    if let Some(ext) = ext
        && fits
        && bytes.len() <= MAX_IMAGE_BYTES
    {
        return store::save_image_bytes(bytes, ext);
    }
    let mut picture = image::load_from_memory_with_format(bytes, format)
        .context("The picture couldn't be decoded")?;
    if picture.width().max(picture.height()) > MAX_EDGE {
        picture = picture.resize(MAX_EDGE, MAX_EDGE, image::imageops::FilterType::Lanczos3);
    }
    let png = encode(&picture, F::Png)?;
    if png.len() <= MAX_IMAGE_BYTES {
        return store::save_image_bytes(&png, "png");
    }
    let jpeg = encode(&image::DynamicImage::ImageRgb8(picture.to_rgb8()), F::Jpeg)?;
    store::save_image_bytes(&jpeg, "jpg")
}

fn encode(picture: &image::DynamicImage, format: image::ImageFormat) -> Result<Vec<u8>> {
    let mut out = std::io::Cursor::new(Vec::new());
    picture
        .write_to(&mut out, format)
        .context("The picture couldn't be converted")?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::ImageFormat;

    fn picture(width: u32, height: u32, format: image::ImageFormat) -> Vec<u8> {
        let img = image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])
        });
        encode(&image::DynamicImage::ImageRgb8(img), format).unwrap()
    }

    #[test]
    fn small_pictures_are_kept_as_they_are() {
        let dir = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(dir.path().to_path_buf());
        let png = picture(4, 3, image::ImageFormat::Png);
        let saved = prepare_image(&png).unwrap();
        assert_eq!((saved.width, saved.height), (4, 3));
        assert_eq!(std::fs::read(&saved.path).unwrap(), png);
        assert!(saved.path.starts_with(dir.path()));
    }

    #[test]
    fn other_formats_become_png() {
        let dir = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(dir.path().to_path_buf());
        let saved = prepare_image(&picture(5, 2, image::ImageFormat::Bmp)).unwrap();
        assert_eq!(saved.path.extension().unwrap(), "png");
        assert_eq!((saved.width, saved.height), (5, 2));
    }

    #[test]
    fn large_pictures_are_scaled_down() {
        let dir = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(dir.path().to_path_buf());
        let saved = prepare_image(&picture(4000, 1000, image::ImageFormat::Png)).unwrap();
        assert_eq!((saved.width, saved.height), (2000, 500));
    }

    #[test]
    fn other_files_and_folders_go_by_path() {
        let dir = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(dir.path().join("data"));
        let notes = dir.path().join("notes.txt");
        std::fs::write(&notes, "hi").unwrap();
        let broken = dir.path().join("broken.png");
        std::fs::write(&broken, "not a png").unwrap();
        let shot = dir.path().join("shot.PNG");
        std::fs::write(&shot, picture(2, 2, image::ImageFormat::Png)).unwrap();
        let canonical = |p: &Path| std::fs::canonicalize(p).unwrap();
        for path in [notes.as_path(), dir.path(), broken.as_path()] {
            assert_eq!(
                import_path(path),
                SavedAttachment::File {
                    path: canonical(path)
                }
            );
        }
        assert!(matches!(import_path(&shot), SavedAttachment::Image(_)));
    }

    fn smallvec_of(path: &str) -> gpui_kit::ExternalPaths {
        gpui_kit::ExternalPaths(std::iter::once(path.into()).collect())
    }

    #[test]
    fn pastes_prefer_files_then_pictures() {
        let image = gpui_kit::Image::from_bytes(ImageFormat::Png, vec![1, 2]);
        let files = ClipboardItem {
            entries: vec![
                ClipboardEntry::ExternalPaths(smallvec_of("/tmp/a.txt")),
                ClipboardEntry::String(gpui_kit::ClipboardString::new("a.txt".into())),
                ClipboardEntry::Image(image.clone()),
            ],
        };
        assert!(matches!(
            clipboard_payload(&files),
            Some(Payload::Paths(p)) if p == [std::path::PathBuf::from("/tmp/a.txt")]
        ));
        let pictures = ClipboardItem {
            entries: vec![ClipboardEntry::Image(image)],
        };
        assert!(matches!(
            clipboard_payload(&pictures),
            Some(Payload::Images(i)) if i.len() == 1
        ));
        assert!(clipboard_payload(&ClipboardItem::new_string("text".into())).is_none());
    }
}
