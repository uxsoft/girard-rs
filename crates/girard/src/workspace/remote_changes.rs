//! What changed, for paired devices (docs/remote-control.md): the files and
//! lines a session's checkout differs in, the lines an edit's row changes,
//! and the agent's task list. All of it only reads.
//!
//! Git and the disk are read off the main thread. Paths are relative to the
//! checkout, whose own path is never sent; one an edit names outside it stays
//! whole, since that is worth noticing.

use std::path::PathBuf;

use futures::channel::oneshot;
use remote_protocol::rpc::{self, ErrorCode, Reply};

use super::remote_peer::{RemoteReply, refuse};
use super::*;
use crate::canvas::{
    branch::{self, Picked, Target},
    diff::{Changes, FileDiff, FileStatus, LineKind},
};
use crate::edit_diff::{self, ALL_LINES, SHOWN_LINES};
use crate::remote::RemoteResult;
use crate::todos::TodoStatus;

/// Longest line sent, in characters: a minified file is one line.
const MAX_LINE: usize = 1_000;

/// A checkout, and what its branch merges into.
struct Checkout {
    dir: PathBuf,
    target: Option<Target>,
}

impl Checkout {
    /// Its changes: a ticket's since its branch left the target, otherwise
    /// the uncommitted ones; and the target's name. Blocks on git.
    fn read(self) -> Result<(Option<String>, Vec<FileDiff>), (ErrorCode, String)> {
        if !self.dir.is_dir() {
            return Ok((None, Vec::new()));
        }
        let picked = match &self.target {
            Some(_) => Picked::Branch,
            None => Picked::UNCOMMITTED,
        };
        let mut load = branch::Load {
            dir: self.dir,
            root: None,
            target: self.target,
            trail: None,
            picked: Some(picked),
        };
        let mut loaded = branch::load(&load);
        // Without its target there is no branch to compare, and `load`
        // then picks by itself: only uncommitted changes are left to show.
        if load.target.is_some() && loaded.trail.base.is_none() {
            load.picked = Some(Picked::UNCOMMITTED);
            loaded = branch::load(&load);
        }
        match loaded.changes {
            Changes::NotARepo => Ok((None, Vec::new())),
            // Git's own words name folders here.
            Changes::Failed(error) => {
                tracing::warn!("reading changes for a device: {error}");
                Err((
                    ErrorCode::Unavailable,
                    "Git couldn't read the changes.".into(),
                ))
            }
            Changes::Files { files, .. } => Ok((loaded.trail.base.map(|(name, _)| name), files)),
        }
    }
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

pub(super) fn file_status(status: FileStatus) -> rpc::FileStatus {
    match status {
        FileStatus::Modified | FileStatus::Conflicted => rpc::FileStatus::Modified,
        FileStatus::Added | FileStatus::Untracked => rpc::FileStatus::Added,
        FileStatus::Deleted => rpc::FileStatus::Deleted,
        FileStatus::Renamed => rpc::FileStatus::Renamed,
    }
}

fn changed_file(file: &FileDiff) -> rpc::ChangedFile {
    rpc::ChangedFile {
        path: file.path.clone(),
        old_path: file.old_path.clone(),
        status: file_status(file.status),
        added: count(file.additions),
        removed: count(file.deletions),
        binary: file.binary,
    }
}

/// `file` with its first lines, or all that are ever sent.
fn file_diff(file: FileDiff, all: bool) -> rpc::FileDiff {
    let info = changed_file(&file);
    let (file, hidden) = edit_diff::cut(file, if all { ALL_LINES } else { SHOWN_LINES });
    rpc::FileDiff {
        file: info,
        hunks: file
            .hunks
            .into_iter()
            .map(|hunk| rpc::DiffHunk {
                header: shorten(hunk.header),
                lines: hunk
                    .lines
                    .into_iter()
                    .map(|line| rpc::DiffLine {
                        kind: match line.kind {
                            LineKind::Context => rpc::LineKind::Context,
                            LineKind::Added => rpc::LineKind::Added,
                            LineKind::Removed => rpc::LineKind::Removed,
                            LineKind::NoNewline => rpc::LineKind::Note,
                        },
                        old: line.old,
                        new: line.new,
                        text: shorten(line.text),
                    })
                    .collect(),
            })
            .collect(),
        hidden: count(hidden),
        note: file.note,
    }
}

fn shorten(mut text: String) -> String {
    if let Some((at, _)) = text.char_indices().nth(MAX_LINE) {
        text.truncate(at);
        text.push('…');
    }
    text
}

/// Runs `read`, which blocks, off the main thread.
pub(super) fn later(
    cx: &mut Context<Workspace>,
    read: impl FnOnce() -> RemoteResult + Send + 'static,
) -> RemoteReply {
    let (reply, answer) = oneshot::channel();
    cx.background_executor()
        .spawn(async move {
            reply.send(read()).ok();
        })
        .detach();
    RemoteReply::Later(answer)
}

impl Workspace {
    fn remote_checkout(&self, session_id: &str, cx: &App) -> Result<Checkout, (ErrorCode, String)> {
        let Some(session) = self.session_by_id(session_id, cx) else {
            return Err((ErrorCode::NotFound, "There's no such session.".into()));
        };
        let dir = session.read(cx).record.cwd.clone();
        Ok(Checkout {
            target: self.merge_target(&dir),
            dir,
        })
    }

    /// `session.changes`: the files the session's checkout differs in.
    pub(super) fn remote_session_changes(
        &self,
        session_id: &str,
        cx: &mut Context<Self>,
    ) -> RemoteReply {
        let checkout = match self.remote_checkout(session_id, cx) {
            Ok(checkout) => checkout,
            Err(error) => return RemoteReply::Now(Err(error)),
        };
        later(cx, move || {
            let (target, files) = checkout.read()?;
            Ok(Reply::Changes(rpc::Changes {
                target,
                files: files.iter().map(changed_file).collect(),
            }))
        })
    }

    /// `session.diff`: one of those files. The path is only looked up in
    /// the changes just read, so it can't name any other file.
    pub(super) fn remote_session_diff(
        &self,
        session_id: &str,
        path: String,
        all: bool,
        cx: &mut Context<Self>,
    ) -> RemoteReply {
        let checkout = match self.remote_checkout(session_id, cx) {
            Ok(checkout) => checkout,
            Err(error) => return RemoteReply::Now(Err(error)),
        };
        later(cx, move || {
            let (_, files) = checkout.read()?;
            match files.into_iter().find(|file| file.path == path) {
                Some(file) => Ok(Reply::Diffs {
                    files: vec![file_diff(file, all)],
                }),
                None => refuse(ErrorCode::NotFound, "This file has no changes any more."),
            }
        })
    }

    /// `item.diff`: what an edit's row changes, as its card shows it here.
    pub(super) fn remote_item_diff(
        &self,
        session_id: &str,
        ix: usize,
        all: bool,
        cx: &mut Context<Self>,
    ) -> RemoteReply {
        let Some(session) = self.session_by_id(session_id, cx) else {
            return RemoteReply::Now(refuse(ErrorCode::NotFound, "There's no such session."));
        };
        session.update(cx, |s, cx| s.ensure_transcript(cx));
        let s = session.read(cx);
        let Some(edit) = s.edit_for_device(ix) else {
            return RemoteReply::Now(refuse(ErrorCode::NotFound, "There's no such edit."));
        };
        let cwd = s.record.cwd.clone();
        later(cx, move || {
            let base = match edit.base {
                // Not read yet, and the files are still as they were.
                None if edit.undecided => edit_diff::read_base(&edit.name, &edit.input, &cwd),
                base => base,
            };
            let mut files = edit_diff::files(&edit.name, &edit.input, base.as_ref());
            if files.is_empty() {
                return refuse(ErrorCode::NotFound, "There's no such edit.");
            }
            for file in &mut files {
                file.path = edit_diff::display_path(&file.path, &cwd).to_string();
            }
            Ok(Reply::Diffs {
                files: files.into_iter().map(|f| file_diff(f, all)).collect(),
            })
        })
    }

    /// `session.tasks`: the agent's task list.
    pub(super) fn remote_session_tasks(&self, session_id: &str, cx: &App) -> RemoteResult {
        let Some(session) = self.session_by_id(session_id, cx) else {
            return refuse(ErrorCode::NotFound, "There's no such session.");
        };
        let todos = session.read(cx).todos.clone();
        Ok(Reply::Tasks {
            tasks: todos
                .iter()
                .flat_map(|todos| todos.iter())
                .map(|todo| rpc::AgentTask {
                    text: todo.content.clone(),
                    active: todo.active_form.clone(),
                    status: match todo.status {
                        TodoStatus::Pending => rpc::TaskStatus::Pending,
                        TodoStatus::InProgress => rpc::TaskStatus::InProgress,
                        TodoStatus::Completed => rpc::TaskStatus::Completed,
                    },
                })
                .collect(),
        })
    }
}
