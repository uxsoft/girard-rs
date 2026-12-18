//! Real-window tests of the whole workspace, by feature. Most need Vulkan, so
//! they are ignored by default and write screenshots under `target/*-test`.

use super::Workspace;
use crate::design;
use crate::test_support::{HeadlessExt as _, drawing_cx, plain_cx, preview_cx, preview_output};
use gpui_kit::component::{Theme, ThemeMode, WindowExt as _};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Entity, HeadlessAppContext, ParentElement as _, px, size,
};
use std::{path::PathBuf, time::Duration};

mod agents;
mod analytics;
mod browser;
mod canvas;
mod readme;
mod remote;
mod settings;
mod shell;
mod terminal;
mod tickets;

/// The open menus' rows labelled `label`. A Custom row keeps its submenu's
/// menu registered, so rows are looked up across every menu.
fn menu_rows(window: &mut gpui_kit::Window, label: &str) -> Vec<gpui_kit::test::ElementSnapshot> {
    (0..64usize)
        .flat_map(|ix| window.find_all(ix))
        .filter(|row| {
            row.label() == Some(label) && row.path().iter().any(|id| *id == "popup-menu".into())
        })
        .collect()
}

/// Fails when the canvas of a 1400px-wide window is blank below its tab and
/// toolbar rows: rendered text leaves many shades where an empty body is one
/// flat colour.
fn assert_canvas_drawn(shot: &image::RgbaImage, what: &str) {
    let scale = shot.width() / 1400;
    // Clear of the chat column beside the canvas.
    let canvas_left = 700 * scale;
    let shades: std::collections::HashSet<_> = (canvas_left..shot.width())
        .flat_map(|x| (110 * scale..shot.height()).map(move |y| (x, y)))
        .map(|(x, y)| shot.get_pixel(x, y).0)
        .collect();
    assert!(shades.len() > 16, "the {what} body is blank");
}
