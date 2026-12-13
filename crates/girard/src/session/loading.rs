//! Transcripts in memory only while they are used: a session not open for a
//! while keeps a digest of its items (see [`crate::transcript`]) and reads
//! them back when it is opened, searched, or sent a message.

use std::time::{Duration, Instant};

use super::*;
use crate::transcript::TranscriptDigest;

/// A conversation not shown for this long is let go, if nothing runs in it.
pub const UNLOAD_IDLE: Duration = Duration::from_secs(10 * 60);

/// Transcripts up to this size are read back at once when opened; larger
/// ones off the UI thread, showing that they load meanwhile.
const READ_AT_ONCE: u64 = 1 << 20;

impl Session {
    pub fn transcript_loaded(&self) -> bool {
        self.record.items.is_loaded()
    }

    /// Reads the transcript back now, if it isn't loaded.
    pub fn ensure_transcript(&mut self, cx: &mut Context<Self>) {
        if self.transcript_loaded() {
            return;
        }
        let _span = crate::perf::span("transcript_load");
        crate::perf::count(crate::perf::Counter::TranscriptLoad);
        self.loading = None;
        if let Err(err) = self.record.items.load() {
            tracing::error!("Can't read conversation {}: {err:#}", self.record.id);
        }
        self.transcript_installed(cx);
    }

    /// Reads the transcript back for showing it: small ones at once, others
    /// in the background.
    pub fn request_transcript(&mut self, cx: &mut Context<Self>) {
        self.last_render = cx.background_executor().now();
        if self.transcript_loaded() || self.loading.is_some() {
            return;
        }
        let path = store::session_path(&self.record.id);
        if std::fs::metadata(&path).map_or(0, |m| m.len()) <= READ_AT_ONCE {
            return self.ensure_transcript(cx);
        }
        crate::perf::count(crate::perf::Counter::TranscriptLoad);
        let read = cx.background_spawn(async move {
            let _span = crate::perf::span("transcript_load");
            store::read_transcript(&path)
        });
        self.loading = Some(cx.spawn(async move |this, cx| {
            let read = read.await;
            this.update(cx, |this, cx| {
                this.loading = None;
                if this.transcript_loaded() {
                    return;
                }
                match read {
                    Ok(items) => {
                        this.record.items.replace_with(items);
                        this.transcript_installed(cx);
                    }
                    // Tried again, now marking it failed if it fails.
                    Err(_) => this.ensure_transcript(cx),
                }
            })
            .ok();
        }));
        cx.notify();
    }

    /// Rebuilds what is derived from the items once they are back.
    fn transcript_installed(&mut self, cx: &mut Context<Self>) {
        self.tool_index = self
            .record
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, it)| match it {
                ChatItem::Tool { id, .. } => Some((id.clone(), i)),
                _ => None,
            })
            .collect();
        self.refresh_todos();
        self.plan_ui = self.plan_ui_state();
        self.saved_rev.set(self.record.items.rev());
        let rows = self.record.items.len() + self.indicator_shown as usize;
        // Rows read back are just there.
        self.fresh.clear();
        self.gliding.clear();
        self.scroller.update(cx, |s, cx| s.reset(rows, cx));
        cx.notify();
    }

    /// Whether the transcript can be let go now: nothing runs or waits in
    /// the session and it hasn't been shown for [`UNLOAD_IDLE`].
    pub fn can_unload(&self, now: Instant) -> bool {
        self.transcript_loaded()
            && !self.record.items.is_failed()
            && now.saturating_duration_since(self.last_render) >= UNLOAD_IDLE
            && !self.busy
            && self.process.is_none()
            && self.queue.is_empty()
            && !self.workflow_running
            && !self.deletion_detached
            && self.search.is_none()
            && self.usage_refresh.is_none()
            && self.loading.is_none()
            && !self.has_pending()
            // Findings waiting for the user are read from the items.
            && !self.record.items.flags().pending_review
            && !self.setup_running()
    }

    /// A worktree setup card still runs.
    fn setup_running(&self) -> bool {
        self.record.items.iter().rev().any(|item| {
            matches!(
                item,
                ChatItem::WorktreeSetup {
                    status: store::SetupStatus::Running,
                    ..
                }
            )
        })
    }

    /// Lets the transcript go, keeping its digest; it is saved first if it
    /// changed since it was.
    pub fn unload_transcript(&mut self, cx: &mut Context<Self>) {
        if !self.transcript_loaded() {
            return;
        }
        if self.record.items.rev() != self.saved_rev.get() {
            self.save();
        }
        crate::perf::count(crate::perf::Counter::TranscriptUnload);
        self.release_view_state(cx);
        let digest = TranscriptDigest::of(&self.record.items, self.record.approved_plan_item);
        self.record
            .items
            .unload(digest, &store::session_path(&self.record.id));
        self.tool_index.clear();
        self.expanded.clear();
        self.fresh.clear();
        self.gliding.clear();
        self.streaming_text = None;
        self.streaming_thinking = None;
        self.turn_start = None;
        self.touched = None;
        self.plan_ui = None;
        self.scroller.update(cx, |s, cx| s.reset(0, cx));
        cx.notify();
    }

    /// Drops what showing the transcript built, rebuilt when it shows again:
    /// text views, prepared Markdown and decoded pictures.
    pub fn release_view_state(&mut self, cx: &mut Context<Self>) {
        if self.search.is_some() {
            return;
        }
        self.text_views.clear();
        self.part_markdown.clear();
        self.edits.release();
        self.laid_out.clear();
        if !self.transcript_loaded() {
            return;
        }
        for item in self.record.items.iter() {
            let paths: Vec<&std::path::Path> = match item {
                ChatItem::Tool { images, .. } => images.iter().map(|i| i.path.as_path()).collect(),
                ChatItem::User { attachments, .. } => attachments
                    .iter()
                    .filter_map(|a| match a {
                        store::SavedAttachment::Image(image) => Some(image.path.as_path()),
                        store::SavedAttachment::File { .. } => None,
                    })
                    .collect(),
                _ => continue,
            };
            for path in paths {
                ImageSource::from(path.to_path_buf()).remove_asset(cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Session, UNLOAD_IDLE};
    use crate::store::{
        self, AgentSetup, ChatItem, Decision, ProjectRecord, SessionRecord, TestDataDir,
    };
    use crate::transcript::Transcript;
    use crate::transcript::TranscriptDigest;
    use gpui_kit::{AppContext as _, TestAppContext};
    use std::time::Duration;

    fn record(dir: &std::path::Path) -> SessionRecord {
        let project = ProjectRecord::new("P".into(), dir.into());
        let mut record = SessionRecord::new(&project, AgentSetup::default());
        record.items = Transcript::from(vec![
            ChatItem::User {
                text: "Hello".into(),
                presentation: None,
                attachments: Vec::new(),
                at: None,
            },
            ChatItem::Assistant {
                text: "Hi there".into(),
                presentation: None,
            },
        ]);
        store::save_session(&record).unwrap();
        record
    }

    fn idle(cx: &mut TestAppContext) {
        cx.executor()
            .advance_clock(UNLOAD_IDLE + Duration::from_secs(1));
    }

    #[gpui_kit::test]
    fn idle_transcripts_unload_and_read_back(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let _data = TestDataDir::new(temp.path().join("data"));
        let session = cx.new(|cx| Session::new(record(temp.path()), cx));
        let before = session.read_with(cx, |s, _| serde_json::to_value(&s.record.items).unwrap());
        let now = cx.update(|cx| cx.background_executor().now());
        assert!(
            !session.read_with(cx, |s, _| s.can_unload(now)),
            "just shown"
        );
        idle(cx);
        let now = cx.update(|cx| cx.background_executor().now());
        session.update(cx, |s, cx| {
            assert!(s.can_unload(now));
            let status = s.status();
            s.unload_transcript(cx);
            assert!(!s.transcript_loaded());
            assert_eq!(s.status(), status);
            assert!(s.record.started());
            assert_eq!(s.scroller.read(cx).item_count(), 0);
            s.ensure_transcript(cx);
            assert!(s.transcript_loaded());
            assert_eq!(s.scroller.read(cx).item_count(), 2);
        });
        let after = session.read_with(cx, |s, _| serde_json::to_value(&s.record.items).unwrap());
        assert_eq!(after, before);
    }

    #[gpui_kit::test]
    fn stopping_an_unloaded_session_leaves_it_unloaded(cx: &mut TestAppContext) {
        // Moving a ticket to Done stops its reviewer, which crashed reading
        // the transcript when it was on disk only.
        let temp = tempfile::tempdir().unwrap();
        let _data = TestDataDir::new(temp.path().join("data"));
        let session = cx.new(|cx| Session::new(record(temp.path()), cx));
        idle(cx);
        session.update(cx, |s, cx| {
            s.unload_transcript(cx);
            s.stop(cx);
            assert!(!s.transcript_loaded());
            assert_eq!(s.scroller.read(cx).item_count(), 0);
            s.detach_for_deletion(cx);
            assert!(!s.transcript_loaded());
        });
    }

    #[gpui_kit::test]
    fn stopping_an_unloaded_session_that_waits_reads_it_back(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let _data = TestDataDir::new(temp.path().join("data"));
        let session = cx.new(|cx| Session::new(record(temp.path()), cx));
        let items = vec![ChatItem::Question {
            request_id: "1".into(),
            input: serde_json::Value::Null,
            answers: Vec::new(),
            decision: Decision::Pending,
        }];
        let path = temp.path().join("waiting.json");
        std::fs::write(&path, serde_json::json!({ "items": items }).to_string()).unwrap();
        let digest = TranscriptDigest::of(&Transcript::from(items), None);
        assert!(digest.flags.pending());
        session.update(cx, |s, cx| {
            s.unload_transcript(cx);
            s.record.items = Transcript::unloaded_from(digest, &path);
            s.stop(cx);
            assert!(s.transcript_loaded());
            assert!(matches!(
                s.record.items.get(0),
                Some(ChatItem::Question {
                    decision: Decision::Cancelled,
                    ..
                })
            ));
            assert!(s.fresh.is_empty(), "read back rows are just there");
            assert_eq!(s.scroller.read(cx).item_count(), 1);
        });
    }

    #[gpui_kit::test]
    fn live_rows_arrive_and_read_back_rows_do_not(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let _data = TestDataDir::new(temp.path().join("data"));
        let session = cx.new(|cx| Session::new(record(temp.path()), cx));
        session.update(cx, |s, cx| {
            s.ensure_transcript(cx);
            assert!(s.fresh.is_empty(), "read back rows are just there");
            s.info("A notice".into(), cx);
            assert_eq!(s.fresh.keys().copied().collect::<Vec<_>>(), [2]);
            assert!(s.fresh[&2].opens, "a new row opens to its height");
        });
        cx.executor().advance_clock(Duration::from_millis(500));
        session.update(cx, |s, cx| {
            s.info("Another".into(), cx);
            assert_eq!(
                s.fresh.keys().copied().collect::<Vec<_>>(),
                [3],
                "a settled row is let go"
            );
            s.unload_transcript(cx);
            s.ensure_transcript(cx);
            assert!(s.fresh.is_empty());
        });
    }

    #[gpui_kit::test]
    fn a_decided_card_fades_in_where_it_was(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let _data = TestDataDir::new(temp.path().join("data"));
        let session = cx.new(|cx| Session::new(record(temp.path()), cx));
        session.update(cx, |s, cx| {
            s.ensure_transcript(cx);
            s.after_decision(1, cx);
            assert!(!s.fresh[&1].opens, "its summary doesn't reopen");
        });
    }

    #[gpui_kit::test]
    fn busy_sessions_stay_loaded(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let _data = TestDataDir::new(temp.path().join("data"));
        let session = cx.new(|cx| Session::new(record(temp.path()), cx));
        session.update(cx, |s, cx| s.start_busy(cx));
        idle(cx);
        let now = cx.update(|cx| cx.background_executor().now());
        assert!(!session.read_with(cx, |s, _| s.can_unload(now)));
    }

    #[gpui_kit::test]
    fn changes_read_an_unloaded_transcript_back_first(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let _data = TestDataDir::new(temp.path().join("data"));
        let session = cx.new(|cx| Session::new(record(temp.path()), cx));
        idle(cx);
        session.update(cx, |s, cx| {
            s.unload_transcript(cx);
            s.info("A notice".into(), cx);
            assert!(s.transcript_loaded());
            assert_eq!(s.record.items.len(), 3);
            assert_eq!(s.scroller.read(cx).item_count(), 3);
            s.save();
        });
        store::flush_session_saves();
        let id = session.read_with(cx, |s, _| s.id().to_string());
        let saved = store::read_transcript(&store::session_path(&id)).unwrap();
        assert_eq!(saved.len(), 3, "nothing was lost");
    }

    #[gpui_kit::test]
    fn unreadable_transcripts_are_never_written(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let _data = TestDataDir::new(temp.path().join("data"));
        let session = cx.new(|cx| Session::new(record(temp.path()), cx));
        idle(cx);
        let id = session.read_with(cx, |s, _| s.id().to_string());
        session.update(cx, |s, cx| s.unload_transcript(cx));
        store::flush_session_saves();
        let file = store::session_path(&id);
        std::fs::write(&file, b"{ not json").unwrap();
        session.update(cx, |s, cx| {
            s.ensure_transcript(cx);
            assert!(s.record.items.is_failed());
            s.record.title = "Renamed".into();
            s.save();
        });
        store::flush_session_saves();
        assert_eq!(std::fs::read(&file).unwrap(), b"{ not json");
    }
}
