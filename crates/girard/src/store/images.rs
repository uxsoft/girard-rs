//! Pictures and files attached to messages, saved under the data
//! directory.

use super::*;

/// An image saved under [`images_dir`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedImage {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
}

pub fn images_dir() -> PathBuf {
    data_dir().join("images")
}

/// Saves a tool's base64 image under [`images_dir`], named by its content so
/// the same picture is stored once.
pub fn save_image(image: &ImageData) -> Result<SavedImage> {
    use base64::Engine as _;

    let bytes = base64::engine::general_purpose::STANDARD
        .decode(image.data.trim())
        .context("Image isn't valid base64")?;
    save_image_bytes(&bytes, image_ext(&image.media_type))
}

/// The file extension images of MIME type `media_type` are saved with.
pub(super) fn image_ext(media_type: &str) -> &'static str {
    match media_type {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "image/bmp" => "bmp",
        _ => "png",
    }
}

/// The MIME type of an image saved with extension `ext`, as sent to models
/// (which take PNG, JPEG, GIF and WebP).
pub(super) fn image_media_type(ext: &str) -> &'static str {
    match ext.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => "image/png",
    }
}

/// Saves `bytes` under [`images_dir`] with extension `ext`, named by their
/// content so the same picture is stored once.
pub fn save_image_bytes(bytes: &[u8], ext: &str) -> Result<SavedImage> {
    use std::hash::{Hash as _, Hasher as _};

    let size = imagesize::blob_size(bytes).context("Unreadable image")?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    let path = images_dir().join(format!("{:016x}.{ext}", hasher.finish()));
    if !path.exists() {
        write_atomic(&path, bytes)?;
    }
    Ok(SavedImage {
        path,
        width: size.width as u32,
        height: size.height as u32,
    })
}

/// A picture or file the user attached to a message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SavedAttachment {
    /// A copy under [`images_dir`], sent for the model to see.
    Image(SavedImage),
    /// The user's own file or folder, passed to the agent by path.
    File { path: PathBuf },
}

impl SavedAttachment {
    pub fn path(&self) -> &Path {
        match self {
            Self::Image(image) => &image.path,
            Self::File { path } => path,
        }
    }

    pub fn name(&self) -> String {
        folder_name(self.path())
    }

    pub fn to_agent(&self) -> agent_core::Attachment {
        match self {
            Self::Image(image) => {
                let ext = image.path.extension().and_then(|e| e.to_str());
                agent_core::Attachment::Image {
                    path: image.path.clone(),
                    media_type: image_media_type(ext.unwrap_or_default()).into(),
                }
            }
            Self::File { path } => agent_core::Attachment::File { path: path.clone() },
        }
    }
}
