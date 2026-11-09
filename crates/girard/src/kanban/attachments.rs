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
    /// The name it was attached with, unique among the ticket's
    /// attachments; a picture's copy is named by its content.
    pub name: String,
    #[serde(flatten)]
    pub file: SavedAttachment,
    /// A file copy's size in bytes, read when it was made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Where the file was attached from; pasted pictures have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<PathBuf>,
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
            SavedAttachment::File { .. } => {
                self.size.map(crate::text::human_bytes).unwrap_or_default()
            }
        }
    }

    /// The copy the ticket owns in its folder, which goes when the
    /// attachment does; pictures are shared with chat and stay.
    pub fn owned_copy(&self) -> Option<&Path> {
        match &self.file {
            SavedAttachment::File { path } => Some(path),
            SavedAttachment::Image(_) => None,
        }
    }

    /// Whether `other` attaches the same thing: the same picture, or a copy
    /// of the same file.
    fn same_as(&self, other: &Self) -> bool {
        match (&self.file, &other.file) {
            (SavedAttachment::Image(a), SavedAttachment::Image(b)) => a.path == b.path,
            _ => self.source.is_some() && self.source == other.source,
        }
    }
}

/// Adds `attachment` to `list` under a name none of the others has, unless
/// it's already there; `false` then, and its copy is the caller's to
/// [`discard`].
pub fn push_unique(list: &mut Vec<TicketAttachment>, mut attachment: TicketAttachment) -> bool {
    if list.iter().any(|a| a.same_as(&attachment)) {
        return false;
    }
    attachment.name = unique_name(&attachment.name, |n| list.iter().any(|a| a.name == n));
    list.push(attachment);
    true
}

/// Whether a copy of the file at `source` is among `list`.
pub fn has_source(list: &[TicketAttachment], source: &Path) -> bool {
    list.iter().any(|a| a.source.as_deref() == Some(source))
}

/// The owned copies among `attachments`.
pub fn copies(attachments: &[TicketAttachment]) -> Vec<PathBuf> {
    attachments
        .iter()
        .filter_map(|a| a.owned_copy().map(Path::to_path_buf))
        .collect()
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
/// copy of the file in the ticket's folder. Only regular files are taken:
/// reading a pipe or a device could wait forever.
pub fn import_path(id: &str, path: &Path) -> Result<TicketAttachment> {
    let name = file_name(path);
    let meta = std::fs::metadata(path).with_context(|| format!("Cannot read {name}"))?;
    ensure!(!meta.is_dir(), "Folders can't be attached to a ticket.");
    ensure!(meta.is_file(), "{name} isn't a regular file.");
    let source = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    match crate::attachments::import_path(&source) {
        SavedAttachment::Image(image) => Ok(TicketAttachment {
            name,
            file: SavedAttachment::Image(image),
            size: None,
            source: Some(source),
        }),
        SavedAttachment::File { .. } => {
            ensure!(
                meta.len() <= MAX_FILE_BYTES,
                "{name} is larger than {}.",
                crate::text::human_bytes(MAX_FILE_BYTES)
            );
            let (copy, size) = copy_into(&dir(id)?, &source, &name)?;
            Ok(TicketAttachment {
                name: file_name(&copy),
                file: SavedAttachment::File { path: copy },
                size: Some(size),
                source: Some(source),
            })
        }
    }
}

/// A pasted picture, named "Pasted image" (numbered once it joins others).
pub fn pasted(file: SavedAttachment) -> TicketAttachment {
    let ext = file
        .path()
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("png")
        .to_string();
    TicketAttachment {
        name: format!("Pasted image.{ext}"),
        file,
        size: None,
        source: None,
    }
}

/// `name`, or `name (2)` and so on while `taken`.
fn unique_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let as_path = Path::new(name);
    let stem = as_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.to_string());
    let ext = as_path
        .extension()
        .map(|e| e.to_string_lossy().into_owned());
    (1..)
        .map(|n| match (n, &ext) {
            (1, _) => name.to_string(),
            (n, Some(ext)) => format!("{stem} ({n}).{ext}"),
            (n, None) => format!("{stem} ({n})"),
        })
        .find(|candidate| !taken(candidate))
        .expect("unbounded")
}

/// `path`'s file name, or "file" without one.
fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "file".into())
}

/// Copies `source` into `dir` as `name`, or `name (2)` and so on when
/// taken; the copy's path and size.
fn copy_into(dir: &Path, source: &Path, name: &str) -> Result<(PathBuf, u64)> {
    std::fs::create_dir_all(dir).with_context(|| format!("Creating {}", dir.display()))?;
    for _ in 0..1000 {
        let candidate = unique_name(name, |n| dir.join(n).exists());
        let target = dir.join(candidate);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(mut out) => {
                let copied = std::fs::File::open(source)
                    .and_then(|mut input| std::io::copy(&mut input, &mut out));
                return match copied {
                    Ok(size) => Ok((target, size)),
                    Err(error) => {
                        drop(out);
                        let _ = std::fs::remove_file(&target);
                        Err(error).with_context(|| format!("Copying {name}"))
                    }
                };
            }
            // Taken since the check: try the next name.
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error).with_context(|| format!("Copying {name}")),
        }
    }
    anyhow::bail!("Too many files named {name}")
}

/// Deletes the copies of the attachments in `before` that `after` no longer
/// has. Copies nothing lists, such as those an open dialog made, stay.
pub fn remove_detached(before: &[TicketAttachment], after: &[TicketAttachment]) {
    let kept: Vec<&Path> = after.iter().filter_map(|a| a.owned_copy()).collect();
    let detached: Vec<PathBuf> = copies(before)
        .into_iter()
        .filter(|copy| !kept.contains(&copy.as_path()))
        .collect();
    discard(&detached);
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

/// Deletes ticket file copies, and their folder once it's empty; only files
/// under [`files_dir`] are touched.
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
        assert_eq!(first.size, Some(5));
        assert_eq!(first.description(), crate::text::human_bytes(5));
        assert_eq!(first.source, Some(source.canonicalize().unwrap()));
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
        assert_eq!(picture.owned_copy(), None, "pictures are shared");
        assert!(!files_dir().join(ID).exists());
    }

    #[test]
    fn only_regular_files_are_taken() {
        let (tmp, _data) = data();
        let error = import_path(ID, tmp.path()).unwrap_err();
        assert!(error.to_string().contains("Folders"));
        #[cfg(unix)]
        {
            // A pipe would block the copy until something writes to it.
            let fifo = tmp.path().join("out.log");
            let status = std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap();
            assert!(status.success());
            let error = import_path(ID, &fifo).unwrap_err();
            assert!(error.to_string().contains("regular file"), "{error}");
            let error = import_path(ID, Path::new("/dev/null")).unwrap_err();
            assert!(error.to_string().contains("regular file"), "{error}");
        }
        let file = tmp.path().join("a.txt");
        std::fs::write(&file, "a").unwrap();
        assert!(import_path("../escape", &file).is_err());
    }

    #[test]
    fn attachments_are_unique_by_name_and_by_what_they_attach() {
        let (tmp, _data) = data();
        let one = tmp.path().join("one");
        let two = tmp.path().join("two");
        for dir in [&one, &two] {
            std::fs::create_dir_all(dir).unwrap();
        }
        image::RgbImage::new(4, 3)
            .save(one.join("shot.png"))
            .unwrap();
        image::RgbImage::new(5, 3)
            .save(two.join("shot.png"))
            .unwrap();
        std::fs::write(one.join("crash.log"), "a").unwrap();

        let mut list = Vec::new();
        assert!(push_unique(
            &mut list,
            import_path(ID, &one.join("shot.png")).unwrap()
        ));
        assert!(push_unique(
            &mut list,
            import_path(ID, &two.join("shot.png")).unwrap()
        ));
        let names: Vec<_> = list.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["shot.png", "shot (2).png"]);
        // The same picture again, even pasted.
        let again = import_path(ID, &one.join("shot.png")).unwrap();
        assert!(!push_unique(&mut list, pasted(again.file.clone())));
        assert!(!push_unique(&mut list, again));

        let log = import_path(ID, &one.join("crash.log")).unwrap();
        let copy = import_path(ID, &one.join("crash.log")).unwrap();
        assert!(push_unique(&mut list, log));
        assert!(has_source(
            &list,
            &one.join("crash.log").canonicalize().unwrap()
        ));
        assert!(
            !push_unique(&mut list, copy.clone()),
            "a second copy of the file"
        );
        discard(&copies(std::slice::from_ref(&copy)));
        assert!(!copy.path().exists());
        assert_eq!(list.len(), 3);

        let first = pasted(list[0].file.clone());
        assert_eq!(first.name, "Pasted image.png");
    }

    #[test]
    fn only_detached_copies_are_removed() {
        let (tmp, _data) = data();
        let source = tmp.path().join("a.txt");
        std::fs::write(&source, "a").unwrap();
        let kept = import_path(ID, &source).unwrap();
        let dropped = import_path(ID, &source).unwrap();
        // A copy an open dialog made, which no saved list names yet.
        let unsaved = import_path(ID, &source).unwrap();
        remove_detached(
            &[kept.clone(), dropped.clone()],
            std::slice::from_ref(&kept),
        );
        assert!(kept.path().exists());
        assert!(!dropped.path().exists());
        assert!(unsaved.path().exists());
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
    fn attachments_round_trip_flat() {
        let attachment = TicketAttachment {
            name: "login.png".into(),
            file: SavedAttachment::Image(store::SavedImage {
                path: "/i/1.png".into(),
                width: 4,
                height: 3,
            }),
            size: None,
            source: Some("/home/u/login.png".into()),
        };
        let json = serde_json::to_value(&attachment).unwrap();
        assert_eq!(json["kind"], "image");
        assert_eq!(json["name"], "login.png");
        assert_eq!(json["width"], 4);
        assert!(json.get("size").is_none());
        let back: TicketAttachment = serde_json::from_value(json).unwrap();
        assert_eq!(back, attachment);
    }
}
