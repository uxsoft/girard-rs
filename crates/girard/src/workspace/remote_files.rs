//! A session's files, for paired devices (docs/remote-control.md): folders,
//! search by name, and what one file holds; and the local servers its
//! processes run. All of it only reads.
//!
//! A device sees what Git tracks or would: [`FileIndex`] decides, so an
//! ignored file such as `.env` is neither listed nor sent, by whatever path
//! or link it is asked for.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use futures::channel::oneshot;
use remote_protocol::rpc::{self, ErrorCode, Reply};

use super::remote_changes::{file_status, later};
use super::remote_peer::{RemoteReply, refuse};
use super::*;
use crate::canvas::branch::Target;
use crate::file_index::{self, FileIndex};
use crate::file_ref::split_line;
use crate::remote::{self, RemoteDevice, RemoteResult};

/// Most entries of one folder sent.
const MAX_ENTRIES: usize = 2_000;
/// Most files a search finds.
const MAX_FOUND: usize = 50;
/// Largest file sent: base64 makes it a third larger, and a message holds
/// 16 MiB.
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

const NOT_THERE: &str = "This file isn't in the session's folder, or Git ignores it.";

/// `path` relative to the checkout at `dir`, without `./`; `None` when it
/// leads elsewhere.
fn inside(path: &str, dir: &Path) -> Option<String> {
    let path = match path.strip_prefix("~/") {
        Some(rest) => dirs::home_dir()?.join(rest),
        None => PathBuf::from(path),
    };
    let relative = if path.is_absolute() {
        let real = dir.canonicalize().ok();
        path.strip_prefix(dir)
            .ok()
            .or_else(|| path.strip_prefix(real.as_deref()?).ok())?
            .to_path_buf()
    } else {
        path
    };
    let mut parts = Vec::new();
    for part in relative.components() {
        match part {
            std::path::Component::Normal(part) => parts.push(part.to_str()?),
            std::path::Component::CurDir => {}
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

/// The listed file `asked` names, and where it is. A link counts as what it
/// leads to, which must be listed too.
fn locate(index: &FileIndex, dir: &Path, asked: &str, exact: bool) -> Option<(String, PathBuf)> {
    // A name may hold a colon, so the whole comes first.
    let found = [asked, split_line(asked).0].into_iter().find_map(|asked| {
        let path = inside(asked, dir)?;
        if index.contains(&path) {
            return Some(path);
        }
        index.resolve(&path).filter(|_| !exact).map(str::to_string)
    })?;
    let real = dir.join(&found).canonicalize().ok()?;
    let within = real.strip_prefix(dir.canonicalize().ok()?).ok()?;
    let listed = index.contains(&within.to_str()?.replace('\\', "/"));
    (listed && real.is_file()).then_some((found, real))
}

/// What the file is, by its name, or whether it reads as text.
fn mime(path: &str, data: &[u8]) -> String {
    let guess = mime_guess::from_path(path).first();
    let text = !data.iter().take(8_000).any(|b| *b == 0) && std::str::from_utf8(data).is_ok();
    match guess {
        // `.ts` is a video by its name alone.
        Some(mime) if text && matches!(mime.type_().as_str(), "video" | "audio") => {
            "text/plain".into()
        }
        Some(mime) => mime.essence_str().into(),
        None if text => "text/plain".into(),
        None => "application/octet-stream".into(),
    }
}

fn read(
    index: &FileIndex,
    dir: &Path,
    target: Option<&Target>,
    asked: &str,
    exact: bool,
) -> RemoteResult {
    let found = locate(index, dir, asked, exact)
        // Written since the list was read.
        .or_else(|| locate(&FileIndex::read(dir, target), dir, asked, exact));
    let Some((path, real)) = found else {
        return refuse(ErrorCode::NotFound, NOT_THERE);
    };
    let unreadable = |error: std::io::Error| {
        tracing::warn!("reading a file for a device: {error}");
        (
            ErrorCode::Unavailable,
            "The computer couldn't read this file.".to_string(),
        )
    };
    if std::fs::metadata(&real).map_err(unreadable)?.len() > MAX_FILE_BYTES {
        return refuse(
            ErrorCode::Unavailable,
            "This file is over 8 MB, too large to open here.",
        );
    }
    let data = std::fs::read(&real).map_err(unreadable)?;
    Ok(Reply::File {
        mime: mime(&path, &data),
        name: path,
        data,
    })
}

/// The ports `session`'s processes listen on, reachable on this computer.
fn servers(session: &str, dir: &Path) -> Vec<rpc::LocalServer> {
    let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let processes: BTreeMap<u32, String> = crate::processes::of_session(session, &dir)
        .into_iter()
        .map(|p| (p.pid, p.name))
        .collect();
    let ports: BTreeMap<u16, String> = remote::tunnel::listening()
        .into_iter()
        .filter_map(|(port, pid)| Some((port, processes.get(&pid)?.clone())))
        .collect();
    ports
        .into_iter()
        .map(|(port, process)| rpc::LocalServer { port, process })
        .collect()
}

fn no_session() -> RemoteReply {
    RemoteReply::Now(refuse(ErrorCode::NotFound, "There's no such session."))
}

impl Workspace {
    fn remote_folder(&self, session_id: &str, cx: &App) -> Option<PathBuf> {
        let session = self.session_by_id(session_id, cx)?;
        Some(session.read(cx).record.cwd.clone())
    }

    /// Answers with what `answer`, which may block, makes of the session's
    /// files.
    fn with_index(
        &self,
        session_id: &str,
        cx: &mut Context<Self>,
        answer: impl FnOnce(&FileIndex, &Path, Option<&Target>) -> RemoteResult + Send + 'static,
    ) -> RemoteReply {
        let Some(dir) = self.remote_folder(session_id, cx) else {
            return no_session();
        };
        let target = self.merge_target(&dir);
        let index =
            file_index::hub(cx).update(cx, |indexes, cx| indexes.current(&dir, target.clone(), cx));
        let (reply, answered) = oneshot::channel();
        cx.background_executor()
            .spawn(async move {
                let result = match index.await {
                    Some(index) if dir.is_dir() => answer(&index, &dir, target.as_ref()),
                    _ => refuse(ErrorCode::NotFound, "The session's folder is gone."),
                };
                reply.send(result).ok();
            })
            .detach();
        RemoteReply::Later(answered)
    }

    /// `files.list`: what a folder of the session's checkout holds.
    pub(super) fn remote_files_list(
        &self,
        session_id: &str,
        path: String,
        cx: &mut Context<Self>,
    ) -> RemoteReply {
        self.with_index(session_id, cx, move |index, dir, _| {
            let listed = inside(&path, dir).and_then(|path| index.list(&path));
            let Some(mut listed) = listed else {
                return refuse(
                    ErrorCode::NotFound,
                    "This folder isn't there, or Git ignores it.",
                );
            };
            let more = listed.len() > MAX_ENTRIES;
            listed.truncate(MAX_ENTRIES);
            Ok(Reply::Files {
                entries: listed
                    .into_iter()
                    .map(|entry| rpc::FileEntry {
                        name: entry.name,
                        path: entry.path,
                        dir: entry.dir,
                        status: entry.status.map(file_status),
                        changed: entry.changed,
                    })
                    .collect(),
                more,
            })
        })
    }

    /// `files.find`: the checkout's files that match, changed ones first.
    pub(super) fn remote_files_find(
        &self,
        session_id: &str,
        query: String,
        cx: &mut Context<Self>,
    ) -> RemoteReply {
        self.with_index(session_id, cx, move |index, _, _| {
            let hits = index.find(query.trim(), MAX_FOUND + 1);
            let more = hits.len() > MAX_FOUND;
            let entries = hits
                .changed
                .into_iter()
                .chain(hits.others)
                .take(MAX_FOUND)
                .map(|hit| rpc::FileEntry {
                    name: hit.name().to_string(),
                    status: hit.status.map(file_status),
                    path: hit.path,
                    dir: false,
                    changed: 0,
                })
                .collect();
            Ok(Reply::Files { entries, more })
        })
    }

    /// `file.read`: what one of those files holds.
    pub(super) fn remote_file_read(
        &self,
        session_id: &str,
        path: String,
        exact: bool,
        cx: &mut Context<Self>,
    ) -> RemoteReply {
        self.with_index(session_id, cx, move |index, dir, target| {
            read(index, dir, target, &path, exact)
        })
    }

    /// `servers.list`: the ports the session's processes listen on.
    pub(super) fn remote_servers(&self, session_id: &str, cx: &mut Context<Self>) -> RemoteReply {
        let Some(dir) = self.remote_folder(session_id, cx) else {
            return no_session();
        };
        let session = session_id.to_string();
        later(cx, move || {
            Ok(Reply::Servers {
                servers: servers(&session, &dir),
            })
        })
    }

    /// `tunnel.open`: connects `device` to a port of this computer.
    pub(super) fn remote_tunnel_open(
        &self,
        device: RemoteDevice,
        session_id: &str,
        port: u16,
        cx: &mut Context<Self>,
    ) -> RemoteReply {
        if self.remote_folder(session_id, cx).is_none() {
            return no_session();
        }
        let session = session_id.to_string();
        remote::hub(cx).update(cx, |hub, _| {
            RemoteReply::Later(hub.open_tunnel(&device, session, port))
        })
    }
}
