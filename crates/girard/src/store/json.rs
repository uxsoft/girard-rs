//! Reading and writing JSON files: atomically, keeping unreadable ones,
//! and lists of keyed records.

use super::*;
use agent_core::Locked as _;

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write as _;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    // A temporary file of its own, so saves of one file from two threads
    // don't write into each other's.
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let mut tmp = tempfile::Builder::new()
        .prefix(&format!(".{name}."))
        .suffix(".tmp")
        .tempfile_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.persist(path)?;
    Ok(())
}

/// The JSON file at `path`, or `None` when it is missing or unreadable.
pub(crate) fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
}

/// The JSON file at `path`, or `None` when it is missing. One that can't be
/// read is kept as `<name>.bad` and gives what to tell the user: whoever
/// loaded it must not save over it.
pub(crate) fn load_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>, String> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(unreadable(path, &e)),
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|e| unreadable(path, &e))
}

/// Files [`load_guarded`] couldn't read, with what to tell the user.
static REFUSED: std::sync::Mutex<BTreeMap<PathBuf, String>> =
    std::sync::Mutex::new(BTreeMap::new());

/// Like [`load_json`], but an unreadable file is remembered so
/// [`write_guarded`] never saves over it.
pub(crate) fn load_guarded<T: serde::de::DeserializeOwned>(
    path: &Path,
) -> Result<Option<T>, String> {
    let loaded = load_json(path);
    let mut refused = REFUSED.locked();
    match &loaded {
        Ok(_) => refused.remove(path),
        Err(error) => refused.insert(path.to_owned(), error.clone()),
    };
    loaded
}

/// Writes `value` like [`write_json`], unless [`load_guarded`] couldn't
/// read the file.
pub(crate) fn write_guarded(path: &Path, value: &impl Serialize) -> Result<()> {
    let refused = REFUSED.locked();
    if let Some(error) = refused.get(path) {
        anyhow::bail!("{error}");
    }
    drop(refused);
    write_json(path, value)
}

/// Whether [`load_guarded`] couldn't read `path`, which is then left alone.
pub(crate) fn refused(path: &Path) -> bool {
    REFUSED.locked().contains_key(path)
}

/// Why the files of this data directory that [`load_guarded`] couldn't read
/// are left alone.
pub fn load_errors() -> Vec<String> {
    let dir = data_dir();
    REFUSED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .filter(|(path, _)| path.starts_with(&dir))
        .map(|(_, error)| error.clone())
        .collect()
}

/// Logs that `path` can't be read, copies it to `<name>.bad`, and says so.
pub(crate) fn unreadable(path: &Path, error: &dyn std::fmt::Display) -> String {
    tracing::warn!("reading {}: {error}", path.display());
    let mut bad = path.as_os_str().to_owned();
    bad.push(".bad");
    let bad = PathBuf::from(bad);
    let copy = match std::fs::copy(path, &bad) {
        Ok(_) => format!(" A copy is in {}.", bad.display()),
        Err(e) => {
            tracing::warn!("copying {} to {}: {e}", path.display(), bad.display());
            String::new()
        }
    };
    format!(
        "Couldn't read {}: {error}.{copy} Girard won't change this file until you fix or \
         remove it and restart.",
        path.display()
    )
}

/// Writes `value` to `path` as pretty JSON, atomically.
pub(crate) fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    write_atomic(path, &serde_json::to_vec_pretty(value)?)
}

/// Saves a settings file of the data directory from the settings UI. A
/// failure is logged and shown: the change still applies until restart.
pub(crate) fn save_setting(
    file: &str,
    value: &impl Serialize,
    what: &str,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
) {
    use gpui_kit::component::WindowExt as _;
    if let Err(err) = write_json(&data_dir().join(file), value) {
        tracing::warn!("saving {what}: {err:#}");
        window.push_notification(
            format!("Couldn't save {what}. The change applies until restart."),
            cx,
        );
    }
}

/// Creates a folder in `parent` named `base`, or `base-2`, `base-3`… when
/// taken; returns its name and path.
pub(crate) fn create_unique_dir(
    parent: &Path,
    base: &str,
    what: &str,
) -> Result<(String, PathBuf)> {
    std::fs::create_dir_all(parent)?;
    for name in crate::text::numbered(base, "-") {
        let folder = parent.join(&name);
        match std::fs::create_dir(&folder) {
            Ok(()) => return Ok((name, folder)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).with_context(|| format!("Creating the {what} folder")),
        }
    }
    unreachable!("numbered names never run out")
}

/// The settings file `file` of the data directory, or the default when it is
/// missing or unreadable.
pub(crate) fn load_setting<T: serde::de::DeserializeOwned + Default>(file: &str) -> T {
    read_json(&data_dir().join(file)).unwrap_or_default()
}

/// Saves a settings file of the data directory nobody is shown failing to
/// save, such as what a dialog remembers between openings; logs a failure.
pub(crate) fn save_quietly(file: &str, value: &impl Serialize, what: &str) {
    if let Err(err) = write_json(&data_dir().join(file), value) {
        tracing::warn!("saving {what}: {err:#}");
    }
}

/// A global kept in its own settings file, so stale workspace saves can't
/// undo a change made in the settings dialog.
pub(crate) trait SettingFile:
    gpui_kit::Global + Default + Serialize + serde::de::DeserializeOwned
{
    /// The file in the data directory.
    const FILE: &'static str;
    /// What it holds, for "Couldn't save {WHAT}".
    const WHAT: &'static str;

    fn load() -> Self {
        load_setting(Self::FILE)
    }

    /// Saves `self` and makes it the global.
    fn save(self, window: &mut gpui_kit::Window, cx: &mut gpui_kit::App) {
        save_setting(Self::FILE, &self, Self::WHAT, window, cx);
        cx.set_global(self);
    }
}

/// An item of a [`JsonList`].
pub(crate) trait Keyed {
    fn key(&self) -> &str;
}

/// A list of items saved as `{ "<field>": [...] }` in one file.
pub(crate) struct JsonList<T> {
    pub(super) path: PathBuf,
    pub(super) field: &'static str,
    /// For "saving {what}" in the log.
    pub(super) what: &'static str,
    pub(super) items: Vec<T>,
    /// Why the file couldn't be read; it is then never saved over.
    pub(super) load_error: Option<String>,
}

impl<T: Keyed + Clone + Serialize + serde::de::DeserializeOwned> JsonList<T> {
    /// The list at `path`; empty when missing or unreadable.
    pub fn load(path: PathBuf, field: &'static str, what: &'static str) -> Self {
        let loaded = load_json::<serde_json::Map<String, Value>>(&path).and_then(|saved| {
            saved
                .and_then(|mut saved| saved.remove(field))
                .map(serde_json::from_value::<Vec<T>>)
                .transpose()
                .map_err(|e| unreadable(&path, &e))
        });
        let (items, load_error) = match loaded {
            Ok(items) => (items.unwrap_or_default(), None),
            Err(error) => (Vec::new(), Some(error)),
        };
        Self {
            path,
            field,
            what,
            items,
            load_error,
        }
    }

    /// Why the file couldn't be read, if it couldn't.
    pub fn load_error(&self) -> Option<&str> {
        self.load_error.as_deref()
    }

    pub fn save(&self) -> Result<()> {
        if let Some(error) = &self.load_error {
            anyhow::bail!("{error}");
        }
        let saved = serde_json::json!({ self.field: self.items });
        let result = write_json(&self.path, &saved);
        if let Err(err) = &result {
            tracing::warn!("saving {}: {err:#}", self.what);
        }
        result
    }

    pub fn all(&self) -> &[T] {
        &self.items
    }

    pub fn get(&self, key: &str) -> Option<&T> {
        self.items.iter().find(|item| item.key() == key)
    }

    /// Adds `item` and saves; leaves the list as it was if saving fails.
    pub fn add(&mut self, item: T) -> Result<()> {
        self.items.push(item);
        if let Err(err) = self.save() {
            self.items.pop();
            return Err(err);
        }
        Ok(())
    }

    /// Replaces the item with `item`'s key and saves; leaves the list as it
    /// was if saving fails.
    pub fn replace(&mut self, item: T) -> Result<()> {
        let Some(slot) = self.items.iter_mut().find(|i| i.key() == item.key()) else {
            anyhow::bail!("It no longer exists");
        };
        let previous = std::mem::replace(slot, item);
        if let Err(err) = self.save() {
            let key = previous.key().to_string();
            if let Some(slot) = self.items.iter_mut().find(|i| i.key() == key) {
                *slot = previous;
            }
            return Err(err);
        }
        Ok(())
    }

    /// Adds `items` and saves; leaves the list as it was if saving fails.
    pub fn add_all(&mut self, items: Vec<T>) -> Result<()> {
        let len = self.items.len();
        self.items.extend(items);
        if let Err(err) = self.save() {
            self.items.truncate(len);
            return Err(err);
        }
        Ok(())
    }

    /// Removes the item with `key` and saves; leaves the list as it was if
    /// saving fails.
    pub fn remove(&mut self, key: &str) -> Result<Option<T>> {
        let Some(ix) = self.items.iter().position(|item| item.key() == key) else {
            return Ok(None);
        };
        let item = self.items.remove(ix);
        if let Err(err) = self.save() {
            self.items.insert(ix, item);
            return Err(err);
        }
        Ok(Some(item))
    }

    /// Removes the items `drop` picks, saving the rest when any went; leaves
    /// the list as it was if saving fails.
    pub fn remove_where(&mut self, drop: impl Fn(&T) -> bool) -> Result<Vec<T>> {
        if !self.items.iter().any(&drop) {
            return Ok(Vec::new());
        }
        let previous = self.items.clone();
        let (gone, kept) = std::mem::take(&mut self.items).into_iter().partition(drop);
        self.items = kept;
        if let Err(err) = self.save() {
            self.items = previous;
            return Err(err);
        }
        Ok(gone)
    }
}
