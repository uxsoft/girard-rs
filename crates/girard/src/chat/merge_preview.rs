use super::*;
use crate::design::px;
use crate::store::{AgentSetup, ProjectRecord, SessionRecord, TestDataDir};
use gpui_kit::{
    HeadlessAppContext,
    component::{Theme, ThemeMode},
    test::TestWindowExt as _,
};
use std::{sync::Arc, time::Duration};

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan; writes screenshots under target/merge-ui-test"]
fn merge_message_ui_preview() {
    let output = std::env::current_dir()
        .unwrap()
        .join("../../target/merge-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
    for width in [860., 420.] {
        for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
            let mut cx = HeadlessAppContext::with_platform(
                Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
                Arc::new(crate::assets::Assets),
                gpui_kit::platform::current_headless_renderer,
            );
            cx.update(|cx| {
                gpui_kit::init(cx);
                design::init(cx);
                Theme::change(mode, None, cx);
            });
            let project = ProjectRecord::new("Preview".into(), temp.path().into());
            let mut record = SessionRecord::new(&project, AgentSetup::default());
            record.ticket = Some(crate::session::TicketPhase::Done);
            record.items = crate::transcript::Transcript::from(vec![
                ChatItem::User { text: "Please merge this ticket.".into(), presentation: None, attachments: Vec::new(), at: None, },
                ChatItem::User { text: format!("Merge this ticket using this chat. The target is branch main on remote origin.\n\n{}", crate::kanban::MERGE_INSTRUCTIONS), presentation: Some(ChatPresentation::MergeInstructions), attachments: Vec::new(), at: None, },
                ChatItem::Assistant { text: "Committed the changes and merged **main** into the worktree.\n\n- Conflicts resolved.\n- Relevant checks passed.\n- Worktree is clean.\n\n<girard_merge_ready/>".into(), presentation: Some(ChatPresentation::MergeReady) },
            ]);
            let mut session = None;
            let handle = cx
                .open_window(size(px(width), px(900.)), |window, cx| {
                    let view = cx.new(|cx| Session::new(record, cx));
                    session = Some(view.clone());
                    cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
                })
                .unwrap();
            for expanded in [false, true] {
                if expanded {
                    cx.update(|cx| {
                        session.as_ref().unwrap().update(cx, |s, cx| {
                            s.toggle_expanded(1, cx);
                            s.toggle_expanded(2, cx);
                        })
                    });
                }
                cx.run_until_parked();
                cx.advance_clock(Duration::from_secs(1));
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.run_until_parked();
                cx.capture_screenshot(handle.into())
                    .unwrap()
                    .save(output.join(format!("merge-{appearance}-{width}-{expanded}.png")))
                    .unwrap();
            }
        }
    }
}
