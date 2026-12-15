//! What the tests that open real windows share: a headless app with Girard's
//! look, a window around a [`Workspace`], frames and screenshots.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use gpui_kit::base::Root;
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Context, Entity, HeadlessAppContext, Window, WindowHandle,
    px, size,
};

use super::Workspace;
use crate::{assets::Assets, design, session::Session, store::SessionRecord};

fn themed(mut cx: HeadlessAppContext) -> HeadlessAppContext {
    cx.update(|cx| {
        gpui_kit::init(cx);
        design::init(cx);
    });
    cx
}

fn text() -> Arc<gpui_wgpu::CosmicTextSystem> {
    Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans"))
}

/// A headless app that can't draw, so its tests run everywhere.
pub(crate) fn plain_cx() -> HeadlessAppContext {
    themed(HeadlessAppContext::with_asset_source(
        text(),
        Arc::new(Assets),
    ))
}

/// A headless app with real text and GPU rendering, which needs Vulkan, in
/// the saved appearance.
pub(crate) fn drawing_cx() -> HeadlessAppContext {
    themed(HeadlessAppContext::with_platform(
        text(),
        Arc::new(Assets),
        gpui_kit::platform::current_headless_renderer,
    ))
}

/// [`drawing_cx`] in `mode`, for screenshot previews.
pub(crate) fn preview_cx(mode: ThemeMode) -> HeadlessAppContext {
    let mut cx = drawing_cx();
    cx.update(|cx| Theme::change(mode, None, cx));
    cx
}

/// The directory a preview saves its screenshots to, `target/<name>`.
pub(crate) fn preview_output(name: &str) -> PathBuf {
    let output = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(name);
    std::fs::create_dir_all(&output).unwrap();
    output
}

/// What tests do with a [`HeadlessAppContext`]'s windows.
pub(crate) trait HeadlessExt {
    /// Opens a window `width` by `height` px on a new [`Workspace`].
    fn open_workspace(&mut self, size: (f32, f32)) -> (WindowHandle<Root>, Entity<Workspace>) {
        let (window, workspace, ()) = self.open_workspace_with(size, |_, _, _| ());
        (window, workspace)
    }

    /// [`Self::open_workspace`], run through `seed` before its first frame.
    fn open_workspace_with<R>(
        &mut self,
        size: (f32, f32),
        seed: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> (WindowHandle<Root>, Entity<Workspace>, R);

    /// Draws `window` again.
    fn redraw(&mut self, window: impl Into<AnyWindowHandle>);

    /// Draws `window` `count` times, `step` apart, letting work finish
    /// before each.
    fn frames(&mut self, window: impl Into<AnyWindowHandle>, count: usize, step: Duration);

    /// Saves what `window` shows to `path`.
    fn save_shot(&mut self, window: impl Into<AnyWindowHandle>, path: impl AsRef<Path>);
}

impl HeadlessExt for HeadlessAppContext {
    fn open_workspace_with<R>(
        &mut self,
        (width, height): (f32, f32),
        seed: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> (WindowHandle<Root>, Entity<Workspace>, R) {
        let mut opened = None;
        let window = self
            .open_window(size(px(width), px(height)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                let seeded = view.update(cx, |w, cx| seed(w, window, cx));
                opened = Some((view.clone(), seeded));
                cx.new(|cx| Root::new(view, window, cx))
            })
            .unwrap();
        let (workspace, seeded) = opened.unwrap();
        (window, workspace, seeded)
    }

    fn redraw(&mut self, window: impl Into<AnyWindowHandle>) {
        self.update_window(window.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
    }

    fn frames(&mut self, window: impl Into<AnyWindowHandle>, count: usize, step: Duration) {
        let window = window.into();
        for _ in 0..count {
            self.run_until_parked();
            self.advance_clock(step);
            self.run_until_parked();
            self.redraw(window);
        }
        self.run_until_parked();
    }

    fn save_shot(&mut self, window: impl Into<AnyWindowHandle>, path: impl AsRef<Path>) {
        self.capture_screenshot(window.into())
            .unwrap()
            .save(path)
            .unwrap();
    }
}

impl Workspace {
    /// Adds a session for `record` and follows it, as the app does.
    pub(super) fn add_test_session(
        &mut self,
        record: SessionRecord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Session> {
        let session = cx.new(|cx| Session::new(record, cx));
        self._subscriptions
            .extend(Self::watch_session(&session, window, cx));
        self.sessions.push(session.clone());
        session
    }
}
