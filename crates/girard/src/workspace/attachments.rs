use super::*;

use crate::attachments::{self as import, MAX_ATTACHMENTS, Payload};
use store::SavedAttachment;

impl Workspace {
    /// Opens the file picker and attaches what the user chooses.
    pub(super) fn pick_attachments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                this.add_attachment_paths(paths, window, cx)
            })
            .ok();
        })
        .detach();
    }

    /// Takes over a paste carrying files or pictures; false leaves it to the
    /// composer as text.
    pub(super) fn paste_attachments(
        &mut self,
        item: &ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match import::clipboard_payload(item) {
            Some(Payload::Paths(paths)) => self.add_attachment_paths(paths, window, cx),
            Some(Payload::Images(images)) => self.add_clipboard_images(images, window, cx),
            None => return false,
        }
        true
    }

    pub(super) fn add_attachment_paths(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.import_attachments(
            move || paths.iter().map(|p| Ok(import::import_path(p))).collect(),
            window,
            cx,
        );
    }

    fn add_clipboard_images(
        &mut self,
        images: Vec<Image>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.import_attachments(
            move || images.iter().map(import::import_clipboard_image).collect(),
            window,
            cx,
        );
    }

    /// Runs `import` off the main thread and adds its attachments to the draft
    /// of the session in view when it started.
    fn import_attachments(
        &mut self,
        import: impl FnOnce() -> Vec<anyhow::Result<SavedAttachment>> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.composer_owner.clone() else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let results = cx
                .background_executor()
                .spawn(async move { import() })
                .await;
            this.update_in(cx, |this, window, cx| {
                let in_view = this.composer_owner.as_deref() == Some(target.as_str());
                let attachments = if in_view {
                    &mut this.composer_attachments
                } else if this.sessions.iter().any(|s| s.read(cx).id() == target) {
                    &mut this.drafts.entry(target).or_default().attachments
                } else {
                    return;
                };
                let mut dropped = 0;
                for result in results {
                    match result {
                        Ok(attachment) if attachments.contains(&attachment) => {}
                        Ok(_) if attachments.len() >= MAX_ATTACHMENTS => dropped += 1,
                        Ok(attachment) => attachments.push(attachment),
                        Err(e) => {
                            window.push_notification(format!("Cannot attach picture: {e:#}"), cx)
                        }
                    }
                }
                if dropped > 0 {
                    window.push_notification(
                        format!("A message can carry up to {MAX_ATTACHMENTS} attachments."),
                        cx,
                    );
                }
                if in_view {
                    this.composer.update(cx, |c, cx| c.focus(window, cx));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The draft's attachments, above the composer text.
    pub(super) fn render_draft_attachments(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.composer_attachments.is_empty() {
            return None;
        }
        let cards = self
            .composer_attachments
            .iter()
            .enumerate()
            .map(|(ix, attachment)| {
                let id = ElementId::NamedInteger("draft-attachment".into(), ix as u64);
                chat::attachment_card(id, attachment, false)
                    .on_remove(cx.listener(move |this, _, _, cx| {
                        if ix < this.composer_attachments.len() {
                            this.composer_attachments.remove(ix);
                            cx.notify();
                        }
                    }))
                    .into_any_element()
            });
        Some(
            gpui_kit::component::attachment::AttachmentGroup::new("draft-attachments")
                .w_full()
                .with_edge_fade(cx.theme().background)
                .children(cards)
                .into_any_element(),
        )
    }
}
