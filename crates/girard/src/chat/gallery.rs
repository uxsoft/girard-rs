//! Every image in a conversation, in order, for the image viewer.

use super::*;
use crate::image_viewer::{self, GalleryImage, ImageKey};

/// Opens the conversation's images in the viewer at `key`.
pub fn open_image(session: &Entity<Session>, key: ImageKey, window: &mut Window, cx: &mut App) {
    let images = gallery(session.read(cx), cx);
    image_viewer::open(images, &key, window, cx);
}

/// Attached pictures, tools' pictures, and the images and diagrams of the
/// Markdown the transcript shows.
pub(super) fn gallery(session: &Session, cx: &App) -> Vec<GalleryImage> {
    let cwd = &session.record.cwd;
    let dark = cx.theme().is_dark();
    let mut images = Vec::new();
    for (row, item) in session.record.items.iter().enumerate() {
        let markdown = match item {
            ChatItem::User { attachments, .. } => {
                for (n, attachment) in attachments.iter().enumerate() {
                    if let SavedAttachment::Image(image) = attachment {
                        images.push(saved(row, n, image));
                    }
                }
                None
            }
            ChatItem::Tool {
                images: pictures, ..
            } => {
                for (n, image) in pictures.iter().enumerate() {
                    images.push(saved(row, n, image));
                }
                None
            }
            ChatItem::Assistant {
                text,
                presentation: Some(ChatPresentation::MergeReady),
            } => Some(merge::merge_message_body(text, ChatPresentation::MergeReady).to_string()),
            ChatItem::Assistant { .. } => part_text(
                item,
                TextPart::Body,
                session.is_busy(),
                session.plan_shown_in_card(row),
            )
            .map(|text| text.markdown),
            ChatItem::Plan { input, .. } => Some(plan::plan_markdown(session, row, input)),
            _ => None,
        };
        if let Some(markdown) = markdown {
            images.extend(crate::markdown::gallery_images(&markdown, cwd, dark));
        }
    }
    images
}

fn saved(row: usize, n: usize, image: &SavedImage) -> GalleryImage {
    GalleryImage::file(
        ImageKey::Item { row, n },
        &image.path,
        image.width,
        image.height,
    )
}
