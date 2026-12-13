//! Opens the main window where it was left: its size, position, display and
//! whether it was maximized. Wayland tells an app neither its position nor
//! takes one, so only the size and the maximized state come back there.

use std::time::Duration;

use gpui_kit::*;

/// The file in the data directory, apart from `settings.json`, which the
/// workspace loads only once the window is open.
const FILE: &str = "window.json";
const DEFAULT_SIZE: Size<Pixels> = Size {
    width: px(1240.),
    height: px(820.),
};
pub const MIN_SIZE: Size<Pixels> = Size {
    width: px(760.),
    height: px(480.),
};
/// How much of the window must be on a display to find and drag it.
const VISIBLE: Size<Pixels> = Size {
    width: px(100.),
    height: px(50.),
};
/// How long the window must hold still before it is saved.
const SAVE_AFTER: Duration = Duration::from_millis(500);

/// The main window as it was last left.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Saved {
    /// What it returns to when no longer maximized.
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    #[serde(default)]
    maximized: bool,
    /// The display's stable id.
    #[serde(default)]
    display: Option<String>,
}

impl Saved {
    fn bounds(&self) -> Bounds<Pixels> {
        bounds(
            point(px(self.x), px(self.y)),
            size(
                px(self.width).max(MIN_SIZE.width),
                px(self.height).max(MIN_SIZE.height),
            ),
        )
    }

    /// The window now, given what was saved `before`. A maximized or full
    /// screen window keeps the bounds it had in a window: X11 reports the
    /// screen's as the ones to go back to.
    fn after(before: Option<&Saved>, now: WindowBounds, display: Option<String>) -> Saved {
        let maximized = matches!(now, WindowBounds::Maximized(_));
        let windowed = matches!(now, WindowBounds::Windowed(_));
        let bounds = match before {
            Some(before) if !windowed => before.bounds(),
            _ => now.get_bounds(),
        };
        Saved {
            x: bounds.origin.x.into(),
            y: bounds.origin.y.into(),
            width: bounds.size.width.into(),
            height: bounds.size.height.into(),
            maximized,
            display,
        }
    }
}

/// Whether enough of `window` shows on one of `displays`.
fn reachable(window: Bounds<Pixels>, displays: &[Bounds<Pixels>]) -> bool {
    displays.iter().any(|display| {
        let shown = window.intersect(display);
        shown.size.width >= VISIBLE.width && shown.size.height >= VISIBLE.height
    })
}

/// Where the main window opens, and on which display.
pub fn restored(cx: &App) -> (WindowBounds, Option<DisplayId>) {
    let centered = || WindowBounds::centered(None, DEFAULT_SIZE, cx);
    let Some(saved) = crate::store::read_json::<Saved>(&crate::store::data_dir().join(FILE)) else {
        return (centered(), None);
    };
    let displays = cx.displays();
    let on: Vec<_> = displays.iter().map(|d| d.bounds()).collect();
    let bounds = saved.bounds();
    if !reachable(bounds, &on) {
        return (centered(), None);
    }
    let display = displays
        .iter()
        .find(|d| d.uuid().ok().map(|id| id.to_string()) == saved.display)
        .map(|d| d.id());
    let window = if saved.maximized {
        WindowBounds::Maximized(bounds)
    } else {
        WindowBounds::Windowed(bounds)
    };
    (window, display)
}

/// The main window's last known place, saved once it comes to rest.
struct WindowState {
    last: Option<Saved>,
    _save: Option<Task<()>>,
    _bounds: Subscription,
}

/// Keeps the main window's [`WindowState`] for as long as the app runs.
struct MainWindow(Entity<WindowState>);
impl Global for MainWindow {}

impl WindowState {
    fn note(&mut self, window: &Window, cx: &App) {
        let display = window
            .display(cx)
            .and_then(|d| d.uuid().ok())
            .map(|id| id.to_string());
        let now = Saved::after(self.last.as_ref(), window.window_bounds(), display);
        if self.last.as_ref() != Some(&now) {
            crate::store::save_quietly(FILE, &now, "the window's place");
            self.last = Some(now);
        }
    }
}

/// Follows the main window from now on, saving its place.
pub fn follow(window: &mut Window, cx: &mut App) {
    let state = cx.new(|cx| WindowState {
        // A window that opens maximized keeps the size it goes back to.
        last: crate::store::read_json(&crate::store::data_dir().join(FILE)),
        _save: None,
        _bounds: cx.observe_window_bounds(window, |state: &mut WindowState, window, cx| {
            // Read only once at rest: some desktops size a window before
            // they say it is maximized.
            state._save = Some(cx.spawn_in(window, async move |state, cx| {
                cx.background_executor().timer(SAVE_AFTER).await;
                state
                    .update_in(cx, |state, window, cx| state.note(window, cx))
                    .ok();
            }));
        }),
    });
    cx.set_global(MainWindow(state));
}

/// Saves the main window's place now, before the app quits.
pub fn save(window: &Window, cx: &mut App) {
    if let Some(state) = cx.try_global::<MainWindow>().map(|main| main.0.clone()) {
        state.update(cx, |state, cx| state.note(window, cx));
    }
}

#[cfg(test)]
mod tests {
    use super::{Saved, reachable};
    use gpui_kit::{Bounds, Pixels, WindowBounds, bounds, point, px, size};

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        bounds(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[test]
    fn a_maximized_window_keeps_the_size_it_goes_back_to() {
        let windowed = Saved::after(
            None,
            WindowBounds::Windowed(rect(40., 30., 1000., 700.)),
            None,
        );
        assert!(!windowed.maximized);
        let maximized = Saved::after(
            Some(&windowed),
            WindowBounds::Maximized(rect(0., 0., 2560., 1440.)),
            None,
        );
        assert!(maximized.maximized);
        assert_eq!(maximized.bounds(), rect(40., 30., 1000., 700.));
        // Full screen isn't restored, only its window.
        let full = Saved::after(
            Some(&maximized),
            WindowBounds::Fullscreen(rect(0., 0., 2560., 1440.)),
            None,
        );
        assert!(!full.maximized);
        assert_eq!(full.bounds(), rect(40., 30., 1000., 700.));
    }

    #[test]
    fn a_window_left_on_a_missing_display_is_not_reachable() {
        let displays = [rect(0., 0., 1920., 1080.)];
        assert!(reachable(rect(100., 100., 1240., 820.), &displays));
        assert!(reachable(rect(1800., 1000., 1240., 820.), &displays));
        assert!(!reachable(rect(1900., 100., 1240., 820.), &displays));
        assert!(!reachable(rect(2000., 100., 1240., 820.), &displays));
        assert!(!reachable(rect(100., 100., 1240., 820.), &[]));
    }

    #[test]
    fn a_tiny_saved_size_grows_to_the_smallest_allowed() {
        let saved = Saved::after(None, WindowBounds::Windowed(rect(0., 0., 10., 10.)), None);
        assert_eq!(saved.bounds().size, super::MIN_SIZE);
    }
}
