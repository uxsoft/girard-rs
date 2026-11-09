//! Files attached to tickets. Pictures are prepared copies under the images
//! folder, as in chat; any other file is copied into the ticket's own folder
//! under [`files_dir`], so it outlives the original and sandboxes can mount
//! it.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};

use super::Ticket;
use crate::store::{self, SavedAttachment};

/// Most files one ticket carries, as many as a message can.
pub const MAX_ATTACHMENTS: usize = crate::attachments::MAX_ATTACHMENTS;
/// Largest file a ticket takes a copy of.
pub const MAX_FILE_BYTES: u64 = 50 * 1024 * 1024;

/// A picture or file attached to a ticket.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketAttachment {
    /// The name it was attached with; a picture's copy is named by its
    /// content.
    pub name: String,
    #[serde(flatten)]
    pub file: SavedAttachment,
}

impl TicketAttachment {
    pub fn path(&self) -> &Path {
        self.file.path()
    }

    /// What its card says under the name: a picture's size in pixels, a
    /// file's in bytes.
    pub fn description(&self) -> String {
        match &self.file {
            SavedAttachment::Image(image) => format!("{} × {}", image.width, image.height),
            SavedAttachment::File { path } => std::fs::metadata(path)
                .map(|m| crate::text::human_bytes(m.len()))
                .unwrap_or_else(|_| "Missing".into()),
        }
    }
}

/// Where tickets keep copies of their files, one folder per ticket.
pub fn files_dir() -> PathBuf {
    store::data_dir().join("ticket-files")
}

/// Ticket `id`'s folder; the ID must be a UUID, so it can't leave
/// [`files_dir`].
fn dir(id: &str) -> Result<PathBuf> {
    uuid::Uuid::parse_str(id).context("Invalid ticket ID")?;
    Ok(files_dir().join(id))
}

/// Attaches `path` to ticket `id`: a prepared copy of a picture, otherwise a
/// copy of the file in the ticket's folder.
pub fn import_path(id: &str, path: &Path) -> Result<TicketAttachment> {
    let name = file_name(path);
    let meta = std::fs::metadata(path).with_context(|| format!("Cannot read {name}"))?;
    ensure!(!meta.is_dir(), "Folders can't be attached to a ticket.");
    match crate::attachments::import_path(path) {
        SavedAttachment::Image(image) => Ok(TicketAttachment {
            name,
            file: SavedAttachment::Image(image),
        }),
        SavedAttachment::File { path } => {
            ensure!(
                meta.len() <= MAX_FILE_BYTES,
                "{name} is larger than {}.",
                crate::text::human_bytes(MAX_FILE_BYTES)
            );
            let copy = copy_into(&dir(id)?, &path, &name)?;
            Ok(TicketAttachment {
                name: file_name(&copy),
                file: SavedAttachment::File { path: copy },
            })
        }
    }
}

/// Names a pasted picture "Pasted image", numbered past the names in
/// `existing`.
pub fn name_pasted(existing: &[TicketAttachment], file: SavedAttachment) -> TicketAttachment {
    let ext = file
        .path()
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("png")
        .to_string();
    let taken = |name: &str| existing.iter().any(|a| a.name == name);
    let name = (1..)
        .map(|n| match n {
            1 => format!("Pasted image.{ext}"),
            n => format!("Pasted image {n}.{ext}"),
        })
        .find(|name| !taken(name))
        .expect("unbounded");
    TicketAttachment { name, file }
}

/// `path`'s file name, or "file" without one.
fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "file".into())
}

/// Copies `source` into `dir` as `name`, or `name (2)` and so on when taken.
fn copy_into(dir: &Path, source: &Path, name: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(dir).with_context(|| format!("Creating {}", dir.display()))?;
    let as_path = Path::new(name);
    let stem = as_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.to_string());
    let ext = as_path
        .extension()
        .map(|e| e.to_string_lossy().into_owned());
    for n in 1..1000 {
        let candidate = match (n, &ext) {
            (1, _) => name.to_string(),
            (n, Some(ext)) => format!("{stem} ({n}).{ext}"),
            (n, None) => format!("{stem} ({n})"),
        };
        let target = dir.join(candidate);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(mut out) => {
                let copied = std::fs::File::open(source)
                    .and_then(|mut input| std::io::copy(&mut input, &mut out));
                if let Err(error) = copied {
                    drop(out);
                    let _ = std::fs::remove_file(&target);
                    return Err(error).with_context(|| format!("Copying {name}"));
                }
                return Ok(target);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error).with_context(|| format!("Copying {name}")),
        }
    }
    anyhow::bail!("Too many files named {name}")
}

/// Deletes the files in ticket `id`'s folder that `keep` doesn't name, and
/// the folder once it's empty.
pub fn prune(id: &str, keep: &[TicketAttachment]) -> Result<()> {
    let dir = dir(id)?;
    let entries = match std::fs::read_dir(&dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        entries => entries.with_context(|| format!("Reading {}", dir.display()))?,
    };
    for entry in entries {
        let path = entry?.path();
        if !keep.iter().any(|a| a.path() == path) {
            remove_path(&path)?;
        }
    }
    if std::fs::read_dir(&dir)?.next().is_none() {
        std::fs::remove_dir(&dir).with_context(|| format!("Removing {}", dir.display()))?;
    }
    Ok(())
}

/// Deletes ticket `id`'s folder and every file in it.
pub fn remove_all(id: &str) -> Result<()> {
    let Ok(dir) = dir(id) else {
        return Ok(());
    };
    match std::fs::remove_dir_all(&dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result.with_context(|| format!("Removing {}", dir.display())),
    }
}

/// Deletes copies a ticket dialog made and didn't save; only files under
/// [`files_dir`] are touched.
pub fn discard(copies: &[PathBuf]) {
    let root = files_dir();
    for copy in copies.iter().filter(|p| p.starts_with(&root)) {
        if let Err(error) = std::fs::remove_file(copy)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("removing unsaved ticket file {}: {error}", copy.display());
        }
        if let Some(parent) = copy.parent()
            && std::fs::read_dir(parent).is_ok_and(|mut d| d.next().is_none())
        {
            let _ = std::fs::remove_dir(parent);
        }
    }
}

/// Deletes the folders of tickets that aren't `known`, such as those left by
/// a crash while a new ticket's dialog was open.
pub fn sweep_orphans(known: impl Fn(&str) -> bool) {
    let Ok(entries) = std::fs::read_dir(files_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if known(&name.to_string_lossy()) {
            continue;
        }
        if let Err(error) = remove_path(&entry.path()) {
            tracing::warn!("removing orphaned ticket files: {error:#}");
        }
    }
}

fn remove_path(path: &Path) -> Result<()> {
    let result = if path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    result.with_context(|| format!("Removing {}", path.display()))
}

/// Lists `ticket`'s files for an agent to open with its own tools.
pub fn files_note(ticket: &Ticket) -> Option<String> {
    let paths: Vec<&Path> = ticket.attachments.iter().map(|a| a.path()).collect();
    agent_core::files_note(&paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "8a6e0f4e-3a3b-4c55-9d8e-2b1f0c7a9e11";

    fn data() -> (tempfile::TempDir, store::TestDataDir) {
        let dir = tempfile::tempdir().unwrap();
        let guard = store::TestDataDir::new(dir.path().join("data"));
        (dir, guard)
    }

    #[test]
    fn files_are_copied_under_unique_names() {
        let (tmp, _data) = data();
        let source = tmp.path().join("crash.log");
        std::fs::write(&source, "panic").unwrap();
        let first = import_path(ID, &source).unwrap();
        let second = import_path(ID, &source).unwrap();
        assert_eq!(first.name, "crash.log");
        assert_eq!(second.name, "crash (2).log");
        assert!(first.path().starts_with(files_dir().join(ID)));
        assert_eq!(std::fs::read_to_string(second.path()).unwrap(), "panic");
        // The copy outlives the original.
        std::fs::remove_file(&source).unwrap();
        assert!(first.path().exists());
    }

    #[test]
    fn pictures_are_prepared_copies_with_their_names() {
        let (tmp, _data) = data();
        let source = tmp.path().join("login.png");
        image::RgbImage::new(4, 3).save(&source).unwrap();
        let picture = import_path(ID, &source).unwrap();
        assert_eq!(picture.name, "login.png");
        assert!(matches!(picture.file, SavedAttachment::Image(_)));
        assert!(picture.path().starts_with(store::images_dir()));
        assert_eq!(picture.description(), "4 × 3");
        assert!(!files_dir().join(ID).exists());
    }

    #[test]
    fn folders_and_bad_ids_are_refused() {
        let (tmp, _data) = data();
        let error = import_path(ID, tmp.path()).unwrap_err();
        assert!(error.to_string().contains("Folders"));
        let file = tmp.path().join("a.txt");
        std::fs::write(&file, "a").unwrap();
        assert!(import_path("../escape", &file).is_err());
    }

    #[test]
    fn prune_keeps_only_what_is_attached() {
        let (tmp, _data) = data();
        let source = tmp.path().join("a.txt");
        std::fs::write(&source, "a").unwrap();
        let kept = import_path(ID, &source).unwrap();
        let dropped = import_path(ID, &source).unwrap();
        prune(ID, std::slice::from_ref(&kept)).unwrap();
        assert!(kept.path().exists());
        assert!(!dropped.path().exists());
        prune(ID, &[]).unwrap();
        assert!(!files_dir().join(ID).exists());
    }

    #[test]
    fn discard_and_sweep_remove_unsaved_copies() {
        let (tmp, _data) = data();
        let source = tmp.path().join("a.txt");
        std::fs::write(&source, "a").unwrap();
        let copy = import_path(ID, &source).unwrap();
        discard(&[copy.path().to_path_buf(), source.clone()]);
        assert!(!files_dir().join(ID).exists());
        assert!(source.exists(), "only ticket copies are discarded");

        let other = "0b7f0f9c-55a4-4b0f-8d3e-6c1b2a3d4e5f";
        import_path(ID, &source).unwrap();
        import_path(other, &source).unwrap();
        sweep_orphans(|id| id == ID);
        assert!(files_dir().join(ID).exists());
        assert!(!files_dir().join(other).exists());
    }

    #[test]
    fn pasted_pictures_are_numbered() {
        let picture = |n: &str| SavedAttachment::File {
            path: PathBuf::from(format!("/x/{n}.png")),
        };
        let first = name_pasted(&[], picture("a"));
        assert_eq!(first.name, "Pasted image.png");
        let second = name_pasted(std::slice::from_ref(&first), picture("b"));
        assert_eq!(second.name, "Pasted image 2.png");
    }

    #[test]
    fn attachments_round_trip_flat() {
        let attachment = TicketAttachment {
            name: "login.png".into(),
            file: SavedAttachment::Image(store::SavedImage {
                path: "/i/1.png".into(),
                width: 4,
                height: 3,
            }),
        };
        let json = serde_json::to_value(&attachment).unwrap();
        assert_eq!(json["kind"], "image");
        assert_eq!(json["name"], "login.png");
        assert_eq!(json["width"], 4);
        let back: TicketAttachment = serde_json::from_value(json).unwrap();
        assert_eq!(back, attachment);
    }
}
