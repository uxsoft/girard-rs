//! Saving sessions in the background and loading them, from their meta
//! files where those are current.

use super::*;

pub(super) fn sessions_dir() -> PathBuf {
    data_dir().join("sessions")
}

pub fn save_session(record: &SessionRecord) -> Result<()> {
    write_session(&session_path(&record.id), record)
}

/// Where session `id` is saved.
pub fn session_path(id: &str) -> PathBuf {
    sessions_dir().join(format!("{id}.json"))
}

/// Writes `record` to `path` (compact: long transcripts are large) and its
/// meta file beside it. A record whose transcript isn't loaded keeps the
/// items on disk and changes only what precedes them.
pub(super) fn write_session(path: &Path, record: &SessionRecord) -> Result<()> {
    let digest = match record.items.digest() {
        None => {
            write_atomic(path, &serde_json::to_vec(record)?)
                .with_context(|| format!("saving {}", path.display()))?;
            crate::transcript::TranscriptDigest::of(&record.items, record.approved_plan_item)
        }
        Some(digest) => {
            write_header(path, record)?;
            digest.clone()
        }
    };
    write_meta(path, record, digest)
}

/// Rewrites the session file at `path` with `record`'s fields, keeping its
/// items as they are.
pub(super) fn write_header(path: &Path, record: &SessionRecord) -> Result<()> {
    #[derive(Deserialize)]
    struct StoredItems<'a> {
        #[serde(borrow, default)]
        items: Option<&'a serde_json::value::RawValue>,
    }
    let stored = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let items = serde_json::from_slice::<StoredItems>(&stored)
        .with_context(|| format!("reading {}", path.display()))?
        .items
        .map_or("[]", |raw| raw.get());
    let header = SessionRecord {
        items: Default::default(),
        ..record.clone()
    };
    let mut bytes = serde_json::to_vec(&header)?;
    // `items` is the last field, so the stored items go where its `[]` is.
    const EMPTY_TAIL: &[u8] = b"\"items\":[]}";
    anyhow::ensure!(
        bytes.ends_with(EMPTY_TAIL),
        "the session header doesn't end with its items"
    );
    bytes.truncate(bytes.len() - 3);
    bytes.extend_from_slice(items.as_bytes());
    bytes.push(b'}');
    write_atomic(path, &bytes).with_context(|| format!("saving {}", path.display()))
}

/// What loading a session needs without parsing its transcript: the
/// session's fields and a digest of its items, valid while the session
/// file is as `stamp` says.
#[derive(Serialize, Deserialize)]
pub(super) struct SessionMeta {
    pub(super) version: u32,
    pub(super) stamp: FileStamp,
    pub(super) record: SessionRecord,
    pub(super) digest: crate::transcript::TranscriptDigest,
}

pub(super) const META_VERSION: u32 = 1;

/// Identifies a version of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct FileStamp {
    pub(super) len: u64,
    pub(super) modified_ns: u128,
    pub(super) inode: u64,
}

impl FileStamp {
    pub(super) fn of(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        #[cfg(unix)]
        let inode = std::os::unix::fs::MetadataExt::ino(&meta);
        #[cfg(not(unix))]
        let inode = 0;
        Some(Self {
            len: meta.len(),
            modified_ns: meta
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_nanos(),
            inode,
        })
    }
}

/// Session `<id>.json`'s meta file: `meta/<id>.json` beside it, a folder
/// older versions of Girard don't read sessions from.
pub(super) fn meta_path(session: &Path) -> PathBuf {
    let name = session.file_name().unwrap_or_default();
    session.with_file_name("meta").join(name)
}

pub(super) fn write_meta(
    session: &Path,
    record: &SessionRecord,
    digest: crate::transcript::TranscriptDigest,
) -> Result<()> {
    let stamp = FileStamp::of(session).context("the session file is gone")?;
    let meta = SessionMeta {
        version: META_VERSION,
        stamp,
        record: SessionRecord {
            items: Default::default(),
            ..record.clone()
        },
        digest,
    };
    let path = meta_path(session);
    write_atomic(&path, &serde_json::to_vec(&meta)?)
        .with_context(|| format!("saving {}", path.display()))
}

/// Session `path`'s meta file, if it describes the file as it is.
pub(super) fn read_meta(path: &Path) -> Option<SessionMeta> {
    let meta: SessionMeta = read_json(&meta_path(path))?;
    (meta.version == META_VERSION && Some(meta.stamp) == FileStamp::of(path)).then_some(meta)
}

/// Session `path`'s transcript, read again after it was let go.
pub fn read_transcript(path: &Path) -> Result<crate::transcript::Transcript> {
    #[derive(Deserialize)]
    struct StoredItems {
        #[serde(default)]
        items: crate::transcript::Transcript,
    }
    flush_session_saves();
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let mut items = serde_json::from_slice::<StoredItems>(&bytes)
        .with_context(|| format!("reading {}", path.display()))?
        .items;
    // As when the session was loaded: these can no longer be answered.
    items.cancel_pending();
    Ok(items)
}

/// Saves `record` on the session writer thread: a long transcript takes a
/// while to serialize and write, too long for the UI thread. Saves are
/// written in order; a save that a later one of the same file replaces
/// before its turn is skipped.
pub fn save_session_in_background(record: SessionRecord) {
    let path = session_path(&record.id);
    session_writer().send(WriteOp::Save(path, Box::new(record)));
}

/// Waits until the saves queued so far are on disk.
pub fn flush_session_saves() {
    let (done, finished) = std::sync::mpsc::channel();
    session_writer().send(WriteOp::Flush(done));
    finished.recv().ok();
}

/// [`flush_session_saves`] for a panic: waits at most `timeout`, and never
/// starts the writer, as the panic may be its start failing. Whether the
/// saves are on disk.
pub fn flush_session_saves_within(timeout: std::time::Duration) -> bool {
    let Some(writer) = SESSION_WRITER.get() else {
        return true;
    };
    let (done, finished) = std::sync::mpsc::channel();
    writer.send(WriteOp::Flush(done));
    finished.recv_timeout(timeout).is_ok()
}

/// Deletes the session's file after any saves of it queued before, so a
/// late save can't bring it back.
pub fn delete_session(id: &str) -> Result<()> {
    let conversations = conversations_of(id);
    // Its container, if its agent had one, goes with it.
    crate::containers::sessions::remove_container(id);
    let (done, finished) = std::sync::mpsc::channel();
    session_writer().send(WriteOp::Delete(session_path(id), done));
    finished
        .recv()
        .unwrap_or_else(|_| Err(anyhow::anyhow!("The session writer stopped")))?;
    // And so do the harnesses' own logs of it.
    let logs: Vec<PathBuf> = conversations
        .iter()
        .flat_map(|(kind, id)| providers::api_cost::conversation_logs(*kind, id))
        .collect();
    if let Err(e) = providers::api_cost::remove_logs(&logs) {
        tracing::warn!("Cannot delete session {id}'s agent logs: {e:#}");
    }
    Ok(())
}

/// The harness conversations session `id` had, from its meta file when that
/// is current, else from the session file's header.
pub(crate) fn conversations_of(id: &str) -> Vec<(HarnessKind, String)> {
    #[derive(Deserialize)]
    struct Header {
        #[serde(default)]
        conversations: Vec<(HarnessKind, String)>,
        #[serde(default)]
        harness: HarnessKind,
        #[serde(default)]
        harness_session_id: Option<String>,
    }
    let path = session_path(id);
    if let Some(meta) = read_meta(&path) {
        return meta.record.all_conversations();
    }
    read_json::<Header>(&path).map_or_else(Vec::new, |h| {
        known_conversations(&h.conversations, h.harness, h.harness_session_id.as_deref())
    })
}

/// `conversations`, or the `current` one of `harness` when an older record
/// has no list.
pub(super) fn known_conversations(
    conversations: &[(HarnessKind, String)],
    harness: HarnessKind,
    current: Option<&str>,
) -> Vec<(HarnessKind, String)> {
    match current {
        Some(id) if conversations.is_empty() => vec![(harness, id.to_string())],
        _ => conversations.to_vec(),
    }
}

pub(super) enum WriteOp {
    Save(PathBuf, Box<SessionRecord>),
    /// A meta file for the session file at the path, computed as it loaded.
    Meta(
        PathBuf,
        Box<SessionRecord>,
        Box<crate::transcript::TranscriptDigest>,
    ),
    Delete(PathBuf, std::sync::mpsc::Sender<Result<()>>),
    Flush(std::sync::mpsc::Sender<()>),
}

pub(super) struct SessionWriter(std::sync::mpsc::Sender<WriteOp>);

impl SessionWriter {
    pub(super) fn send(&self, op: WriteOp) {
        // The thread lives as long as the process.
        let _ = self.0.send(op);
    }
}

pub(super) static SESSION_WRITER: std::sync::OnceLock<SessionWriter> = std::sync::OnceLock::new();

pub(super) fn session_writer() -> &'static SessionWriter {
    SESSION_WRITER.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<WriteOp>();
        std::thread::Builder::new()
            .name("girard-session-writer".into())
            .spawn(move || {
                while let Ok(op) = rx.recv() {
                    let mut batch = vec![op];
                    batch.extend(rx.try_iter());
                    run_write_batch(batch);
                }
            })
            .expect("starting the session writer");
        SessionWriter(tx)
    })
}

pub(super) fn run_write_batch(batch: Vec<WriteOp>) {
    for (ix, op) in batch.iter().enumerate() {
        match op {
            WriteOp::Save(path, record) => {
                let replaced = batch[ix + 1..]
                    .iter()
                    .any(|later| matches!(later, WriteOp::Save(p, _) if p == path));
                if !replaced && let Err(err) = write_session(path, record) {
                    tracing::warn!("{err:#}");
                }
            }
            WriteOp::Meta(path, record, digest) => {
                // A later save writes its own.
                let replaced = batch[ix + 1..]
                    .iter()
                    .any(|later| matches!(later, WriteOp::Save(p, _) if p == path));
                if !replaced && let Err(err) = write_meta(path, record, (**digest).clone()) {
                    tracing::warn!("{err:#}");
                }
            }
            WriteOp::Delete(path, done) => {
                std::fs::remove_file(meta_path(path)).ok();
                let result = match std::fs::remove_file(path) {
                    Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.into()),
                    _ => Ok(()),
                };
                let _ = done.send(result);
            }
            WriteOp::Flush(done) => {
                let _ = done.send(());
            }
        }
    }
}

/// Every session, transcripts loaded.
#[cfg(test)]
pub fn load_sessions() -> Vec<SessionRecord> {
    load_sessions_measured(Load::Everything).0
}

/// Which transcripts [`load_sessions_measured`] loads.
#[derive(Clone, Copy, Debug)]
pub enum Load<'a> {
    #[cfg(test)]
    Everything,
    /// Only this session's; the others are known by their meta files.
    Only(Option<&'a str>),
}

/// What [`load_sessions_measured`] read.
#[derive(Clone, Copy, Debug, Default)]
pub struct LoadStats {
    pub sessions: usize,
    /// Bytes of session and meta files read.
    pub bytes: u64,
    /// Transcripts parsed in full.
    pub full_parses: usize,
    /// Sessions known by their meta files.
    pub meta_hits: usize,
}

impl std::fmt::Display for LoadStats {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(
            f,
            "sessions={} bytes={} full_parses={} meta_hits={}",
            self.sessions, self.bytes, self.full_parses, self.meta_hits
        )
    }
}

/// One session file as loaded.
pub(super) struct Loaded {
    pub(super) record: SessionRecord,
    pub(super) bytes: u64,
    pub(super) from_meta: bool,
}

/// Loads every session, newest first. A transcript [`Load`] leaves out is
/// replaced by its digest, from the session's meta file while that matches
/// the session file, or else parsed (and the meta file written for next
/// time).
pub fn load_sessions_measured(load: Load) -> (Vec<SessionRecord>, LoadStats) {
    let _span = crate::perf::span("load_sessions");
    flush_session_saves();
    let dir = sessions_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Default::default();
    };
    let paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    remove_orphan_metas(&dir, &paths);
    let load_one = |path: &PathBuf| -> Option<Loaded> {
        let id = path.file_stem()?.to_str()?;
        let keep = match load {
            #[cfg(test)]
            Load::Everything => true,
            Load::Only(keep) => keep == Some(id),
        };
        if !keep && let Some(meta) = read_meta(path) {
            let mut record = meta.record;
            record.items =
                crate::transcript::Transcript::unloaded_from(meta.digest.after_restart(), path);
            return Some(Loaded {
                record,
                bytes: std::fs::metadata(meta_path(path)).map_or(0, |m| m.len()),
                from_meta: true,
            });
        }
        let stamp = FileStamp::of(path);
        let mut record = load_session_file(path)?;
        let digest =
            crate::transcript::TranscriptDigest::of(&record.items, record.approved_plan_item);
        // Only if the file didn't change while it was read.
        if stamp.is_some() && stamp == FileStamp::of(path) && read_meta(path).is_none() {
            let header = SessionRecord {
                items: Default::default(),
                ..record.clone()
            };
            session_writer().send(WriteOp::Meta(
                path.clone(),
                Box::new(header),
                Box::new(digest.clone()),
            ));
        }
        if !keep {
            record.items = crate::transcript::Transcript::unloaded_from(digest, path);
        }
        Some(Loaded {
            record,
            bytes: stamp.map_or(0, |s| s.len),
            from_meta: false,
        })
    };
    // Long transcripts take a while to parse; spread the files over the cores.
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(paths.len().max(1));
    let chunk = paths.len().div_ceil(threads).max(1);
    let loaded: Vec<Loaded> = std::thread::scope(|scope| {
        let workers: Vec<_> = paths
            .chunks(chunk)
            .map(|chunk| scope.spawn(|| chunk.iter().filter_map(load_one).collect::<Vec<_>>()))
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().unwrap_or_default())
            .collect()
    });
    let mut stats = LoadStats {
        sessions: loaded.len(),
        ..Default::default()
    };
    let mut out: Vec<SessionRecord> = loaded
        .into_iter()
        .map(|l| {
            stats.bytes += l.bytes;
            if l.from_meta {
                stats.meta_hits += 1;
            } else {
                stats.full_parses += 1;
            }
            l.record
        })
        .collect();
    out.sort_by_key(|r| std::cmp::Reverse(r.updated_at));
    (out, stats)
}

/// Removes meta files whose session is gone.
pub(super) fn remove_orphan_metas(dir: &Path, sessions: &[PathBuf]) {
    let Ok(metas) = std::fs::read_dir(dir.join("meta")) else {
        return;
    };
    for meta in metas.flatten() {
        let name = meta.file_name();
        if !sessions.iter().any(|s| s.file_name() == Some(&name)) {
            std::fs::remove_file(meta.path()).ok();
        }
    }
}

pub(super) fn load_session_file(path: &Path) -> Option<SessionRecord> {
    let bytes = std::fs::read(path).ok()?;
    match serde_json::from_slice::<SessionRecord>(&bytes) {
        Ok(mut r) => {
            // Requests that were pending when the app quit can no longer be answered.
            r.items.cancel_pending();
            Some(r)
        }
        Err(err) => {
            tracing::warn!("skipping {}: {err}", path.display());
            None
        }
    }
}
