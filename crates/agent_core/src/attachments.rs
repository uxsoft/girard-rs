//! Files and pictures the user attaches to a prompt.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};

use crate::ImageData;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Attachment {
    /// A picture the model should see, in a format models accept.
    Image { path: PathBuf, media_type: String },
    /// Any other file or folder, passed to the agent by path.
    File { path: PathBuf },
}

impl Attachment {
    pub fn path(&self) -> &Path {
        match self {
            Self::Image { path, .. } | Self::File { path } => path,
        }
    }

    /// The image's bytes, base64-encoded.
    pub fn read_image(&self) -> Result<ImageData> {
        use base64::Engine as _;
        let Self::Image { path, media_type } = self else {
            anyhow::bail!("{} is not an image", self.path().display());
        };
        let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        Ok(ImageData {
            media_type: media_type.clone(),
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
        })
    }
}

/// Lists `paths` for the agent to read with its own tools.
pub fn files_note(paths: &[&Path]) -> Option<String> {
    if paths.is_empty() {
        return None;
    }
    let mut note = String::from("Attached files:");
    for path in paths {
        note.push_str("\n- ");
        note.push_str(&path.display().to_string());
    }
    Some(note)
}

/// `text` followed by [`files_note`] for `paths`.
pub fn with_files_note(text: &str, paths: &[&Path]) -> String {
    match files_note(paths) {
        Some(note) if text.trim().is_empty() => note,
        Some(note) => format!("{text}\n\n{note}"),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_list_paths() {
        let (a, b) = (Path::new("/tmp/a.pdf"), Path::new("/tmp/dir"));
        assert_eq!(files_note(&[]), None);
        assert_eq!(
            files_note(&[a, b]).unwrap(),
            "Attached files:\n- /tmp/a.pdf\n- /tmp/dir"
        );
        assert_eq!(with_files_note("hi", &[]), "hi");
        assert_eq!(
            with_files_note("Read this", &[a]),
            "Read this\n\nAttached files:\n- /tmp/a.pdf"
        );
        assert_eq!(with_files_note("  ", &[a]), "Attached files:\n- /tmp/a.pdf");
    }

    #[test]
    fn reads_images_as_base64() {
        let dir = std::env::temp_dir().join(format!("agent-core-att-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("x.png");
        std::fs::write(&path, b"abc").unwrap();
        let image = Attachment::Image {
            path: path.clone(),
            media_type: "image/png".into(),
        };
        let data = image.read_image().unwrap();
        assert_eq!(data.data, "YWJj");
        assert_eq!(data.media_type, "image/png");
        assert!(Attachment::File { path }.read_image().is_err());
        std::fs::remove_dir_all(dir).ok();
    }
}
