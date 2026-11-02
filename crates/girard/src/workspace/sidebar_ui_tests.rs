//! Real-window checks of the sidebar: they need Vulkan, so they are ignored by
//! default and write screenshots under `target/sidebar-ui-test`.

use super::Workspace;
use crate::{assets::Assets, design, store};
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Entity, HeadlessAppContext, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point, point, px, size,
};
use std::{path::PathBuf, sync::Arc, time::Duration};

fn output() -> PathBuf {
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/sidebar-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    output
}

/// A window on a fresh workspace in `mode`.
fn open(
    mode: ThemeMode,
    width: f32,
    height: f32,
) -> (HeadlessAppContext, AnyWindowHandle, Entity<Workspace>) {
    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        design::init(cx);
        Theme::change(mode, None, cx);
    });
    let mut workspace = None;
    let handle = cx
        .open_window(size(px(width), px(height)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            workspace = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap();
    (cx, handle.into(), workspace.unwrap())
}

fn settle(cx: &mut HeadlessAppContext, handle: AnyWindowHandle) {
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .unwrap();
}

fn shoot(cx: &mut HeadlessAppContext, handle: AnyWindowHandle, name: &str) {
    settle(cx, handle);
    cx.capture_screenshot(handle)
        .unwrap()
        .save(output().join(format!("{name}.png")))
        .unwrap();
}

fn mouse_move(
    cx: &mut HeadlessAppContext,
    handle: AnyWindowHandle,
    position: Point<Pixels>,
    pressed: bool,
) {
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: pressed.then_some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }),
            cx,
        );
    })
    .unwrap();
    settle(cx, handle);
}

fn mouse_down(cx: &mut HeadlessAppContext, handle: AnyWindowHandle, position: Point<Pixels>) {
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }),
            cx,
        );
    })
    .unwrap();
    settle(cx, handle);
}

fn mouse_up(cx: &mut HeadlessAppContext, handle: AnyWindowHandle, position: Point<Pixels>) {
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
            }),
            cx,
        );
    })
    .unwrap();
    settle(cx, handle);
}

/// Where band `id` is, `y` px down it, in the live window.
fn band_at(
    cx: &mut HeadlessAppContext,
    handle: AnyWindowHandle,
    id: &'static str,
    y: f32,
) -> Point<Pixels> {
    cx.update_window(handle, |_, window, _| {
        let band = window.find(id).bounds();
        point(band.left(), band.top() + px(y))
    })
    .unwrap()
}

/// Drags the handle at `from` through `steps`, leaving the button down.
fn drag_through(
    cx: &mut HeadlessAppContext,
    handle: AnyWindowHandle,
    from: Point<Pixels>,
    steps: &[f32],
) {
    mouse_move(cx, handle, from, false);
    mouse_down(cx, handle, from);
    for x in steps {
        mouse_move(cx, handle, point(px(*x), from.y), true);
    }
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/sidebar-ui-test"]
fn sidebar_handle_ui_preview() {
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        let project = store::ProjectRecord::new("Handle".into(), temp.path().into());
        store::save_projects(std::slice::from_ref(&project)).unwrap();
        let (mut cx, handle, workspace) = open(mode, 1240., 820.);
        settle(&mut cx, handle);
        let shot = |cx: &mut HeadlessAppContext, name: &str| {
            shoot(cx, handle, &format!("handle-{name}-{appearance}"));
        };
        let state = |cx: &mut HeadlessAppContext| {
            cx.update(|cx| {
                let w = workspace.read(cx);
                (w.settings.sidebar_collapsed, w.settings.sidebar_width)
            })
        };

        // The line is the sidebar's last pixel.
        let edge = band_at(&mut cx, handle, "sidebar-resize", 300.);
        assert_eq!(edge.x, px(design::SIDEBAR_WIDTH - 1.));
        shot(&mut cx, "rest");
        mouse_move(&mut cx, handle, edge, false);
        shot(&mut cx, "hover");
        cx.advance_clock(Duration::from_secs(1));
        shot(&mut cx, "hover-tooltip");

        // Grabbable either side of the line: from over the main pane here.
        drag_through(
            &mut cx,
            handle,
            point(edge.x + px(3.), edge.y),
            &[340., 400.],
        );
        assert_eq!(state(&mut cx), (false, Some(400.)));
        shot(&mut cx, "drag");
        mouse_move(&mut cx, handle, point(px(900.), edge.y), true);
        assert_eq!(state(&mut cx).1, Some(design::SIDEBAR_MAX_WIDTH));
        shot(&mut cx, "max");
        mouse_move(&mut cx, handle, point(px(200.), edge.y), true);
        assert_eq!(state(&mut cx).1, Some(design::SIDEBAR_MIN_WIDTH));
        shot(&mut cx, "min");

        // Past the snap point it holds its minimum until the drag ends.
        mouse_move(&mut cx, handle, point(px(120.), edge.y), true);
        assert_eq!(state(&mut cx), (false, Some(design::SIDEBAR_MIN_WIDTH)));
        shot(&mut cx, "pending");
        mouse_up(&mut cx, handle, point(px(120.), edge.y));
        assert_eq!(
            state(&mut cx),
            (true, None),
            "collapses, keeping the width from before the drag"
        );
        assert!(cx.update(|cx| workspace.read(cx).panel_drag.is_none()));
        shot(&mut cx, "rail");

        // From the rail, and grabbable from inside it: staying below the snap
        // point leaves it on the rail, without a readout.
        let rail = band_at(&mut cx, handle, "sidebar-resize", 300.);
        assert_eq!(rail.x, px(design::SIDEBAR_RAIL - 1.));
        drag_through(
            &mut cx,
            handle,
            point(rail.x - px(3.), rail.y),
            &[80., 100.],
        );
        assert_eq!(state(&mut cx), (true, None));
        assert!(cx.update(|cx| {
            workspace
                .read(cx)
                .panel_drag
                .as_ref()
                .unwrap()
                .readout
                .is_none()
        }));
        mouse_up(&mut cx, handle, point(px(100.), rail.y));
        assert_eq!(state(&mut cx), (true, None));

        drag_through(&mut cx, handle, rail, &[200., 320.]);
        assert_eq!(state(&mut cx), (false, Some(320.)));
        shot(&mut cx, "from-rail");
        mouse_up(&mut cx, handle, point(px(320.), rail.y));
        assert_eq!(state(&mut cx), (false, Some(320.)));

        // A double-click restores the default.
        cx.update_window(handle, |_, window, cx| {
            window.double_click("sidebar-resize", cx);
            window.render_frame(cx);
        })
        .unwrap();
        settle(&mut cx, handle);
        assert_eq!(state(&mut cx), (false, None));

        // The canvas's edge behaves the same.
        cx.update(|cx| workspace.update(cx, |w, cx| w.toggle_canvas(cx)));
        settle(&mut cx, handle);
        let canvas = band_at(&mut cx, handle, "canvas-resize", 300.);
        drag_through(
            &mut cx,
            handle,
            point(canvas.x - px(3.), canvas.y),
            &[800., 700.],
        );
        shot(&mut cx, "canvas-drag");
        assert_eq!(
            cx.update(|cx| workspace.read(cx).settings.canvas_width),
            Some(540.)
        );
        mouse_move(&mut cx, handle, point(px(1200.), canvas.y), true);
        shot(&mut cx, "canvas-pending");
        assert!(cx.update(|cx| workspace.read(cx).settings.canvas_open));
        mouse_up(&mut cx, handle, point(px(1200.), canvas.y));
        assert!(!cx.update(|cx| workspace.read(cx).settings.canvas_open));
    }
}
