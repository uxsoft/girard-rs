//! The desktop computer use acts on: its displays, screenshots, windows and
//! input, one backend per platform. Coordinates are in each platform's
//! input space (points on macOS, logical pixels on Wayland, pixels on X11
//! and Windows), which screenshots are mapped back to.
//!
//! Nothing here knows about GPUI, so the backends can be type-checked for
//! other targets on their own.

use std::time::Duration;

use super::keys::{Key, Modifier};

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod enigo_input;
#[cfg(target_os = "linux")]
mod wayland;
#[cfg(target_os = "linux")]
mod x11;
#[cfg(any(target_os = "macos", target_os = "windows"))]
mod xcap_enigo;

/// A rectangle in input space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }
}

/// A display, as the agent picks it by `index`.
#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    pub index: usize,
    pub rect: Rect,
    pub primary: bool,
}

/// Something carrying a display, such as a backend's monitor handle.
pub trait HasDisplay {
    fn display(&self) -> &Display;
    fn display_mut(&mut self) -> &mut Display;
}

impl HasDisplay for Display {
    fn display(&self) -> &Display {
        self
    }
    fn display_mut(&mut self) -> &mut Display {
        self
    }
}

impl<T> HasDisplay for (Display, T) {
    fn display(&self) -> &Display {
        &self.0
    }
    fn display_mut(&mut self) -> &mut Display {
        &mut self.0
    }
}

/// Orders displays as agents number them on every platform: the primary
/// first, then left to right and top to bottom; and numbers them so.
pub fn order_displays<T: HasDisplay>(items: &mut [T]) {
    items.sort_by(|a, b| {
        let (a, b) = (a.display(), b.display());
        b.primary
            .cmp(&a.primary)
            .then(a.rect.x.total_cmp(&b.rect.x))
            .then(a.rect.y.total_cmp(&b.rect.y))
    });
    for (index, item) in items.iter_mut().enumerate() {
        item.display_mut().index = index;
    }
}

/// A top-level window of some app.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowInfo {
    /// The app's name, as `list_apps` shows it.
    pub app: String,
    pub pid: u32,
    pub rect: Rect,
    pub focused: bool,
    /// A desktop, dock or panel rather than an app's window.
    pub shell: bool,
}

/// A screenshot of one display, in its own pixels.
pub struct Capture {
    pub image: image::RgbaImage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

/// One input event.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    /// Moves the pointer to a point in input space.
    Move {
        x: f64,
        y: f64,
    },
    Button {
        button: Button,
        down: bool,
    },
    /// Scrolls by whole steps: positive `dy` scrolls down, positive `dx` right.
    Scroll {
        dx: i32,
        dy: i32,
    },
    Modifier {
        modifier: Modifier,
        down: bool,
    },
    Key {
        key: Key,
        down: bool,
    },
    Text(String),
}

/// Which backend this desktop gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    MacOs,
    Windows,
    X11,
    Wayland,
    Unsupported,
}

impl Kind {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Kind::MacOs
        } else if cfg!(target_os = "windows") {
            Kind::Windows
        } else if cfg!(target_os = "linux") {
            let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some()
                || std::env::var("XDG_SESSION_TYPE").is_ok_and(|t| t == "wayland");
            if wayland {
                Kind::Wayland
            } else if std::env::var_os("DISPLAY").is_some() {
                Kind::X11
            } else {
                Kind::Unsupported
            }
        } else {
            Kind::Unsupported
        }
    }

    /// Whether Girard can see other apps' windows, and so keep the agent
    /// to the approved ones.
    pub fn enforceable(self) -> bool {
        matches!(self, Kind::MacOs | Kind::Windows | Kind::X11)
    }
}

/// A desktop the agent controls, made on the thread that uses it: input
/// libraries aren't `Send` everywhere.
pub trait Desktop {
    fn displays(&mut self) -> Result<Vec<Display>, String>;
    fn capture(&mut self, display: &Display) -> Result<Capture, String>;
    /// The top-level windows, topmost first; `None` where Girard can't see
    /// them.
    fn windows(&mut self) -> Result<Option<Vec<WindowInfo>>, String>;
    fn input(&mut self, input: &Input) -> Result<(), String>;
}

/// Opens this platform's desktop. On Wayland this starts a RemoteDesktop
/// portal session, whose dialog the user answers first. Tests use a fake.
#[cfg_attr(test, allow(dead_code))]
pub fn open(kind: Kind) -> Result<Box<dyn Desktop>, String> {
    match kind {
        #[cfg(target_os = "linux")]
        Kind::Wayland => Ok(Box::new(wayland::WaylandDesktop::open()?)),
        #[cfg(target_os = "linux")]
        Kind::X11 => Ok(Box::new(x11::X11Desktop::open()?)),
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        Kind::MacOs | Kind::Windows => Ok(Box::new(xcap_enigo::XcapDesktop::open()?)),
        _ => Err(unsupported()),
    }
}

/// The windows on screen without opening a desktop, for `list_apps`; `None`
/// where Girard can't see them.
pub fn window_list(kind: Kind) -> Result<Option<Vec<WindowInfo>>, String> {
    match kind {
        #[cfg(target_os = "linux")]
        Kind::X11 => x11::windows_now().map(Some),
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        Kind::MacOs | Kind::Windows => xcap_enigo::windows_now().map(Some),
        Kind::Wayland => Ok(None),
        _ => Err(unsupported()),
    }
}

fn unsupported() -> String {
    "Computer use isn't available on this desktop: Girard supports macOS, Windows, and Linux \
with X11 or Wayland."
        .into()
}

/// What stops computer use before it starts on this platform, such as
/// macOS permissions Girard lacks.
pub fn preflight(kind: Kind) -> Result<(), Preflight> {
    match kind {
        Kind::Unsupported => Err(Preflight::Unsupported(unsupported())),
        #[cfg(target_os = "macos")]
        Kind::MacOs => xcap_enigo::macos_permissions(),
        _ => Ok(()),
    }
}

#[derive(Debug, PartialEq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub enum Preflight {
    Unsupported(String),
    /// macOS permissions to grant in System Settings: names, and the pane's URL.
    Permissions {
        missing: Vec<&'static str>,
        settings_url: &'static str,
    },
}

/// The pause between the events of one action, so apps see them apart.
pub const STEP: Duration = Duration::from_millis(40);

#[cfg(test)]
mod tests {
    use super::{Display, Rect, order_displays};

    fn display(x: f64, y: f64, primary: bool) -> Display {
        Display {
            index: 99,
            rect: Rect {
                x,
                y,
                width: 100.0,
                height: 100.0,
            },
            primary,
        }
    }

    #[test]
    fn orders_displays_primary_first_then_left_to_right() {
        let mut displays = vec![
            display(200.0, 0.0, false),
            display(-100.0, 0.0, false),
            display(100.0, 0.0, true),
            display(-100.0, -100.0, false),
        ];
        order_displays(&mut displays);
        let order: Vec<(f64, f64, usize)> = displays
            .iter()
            .map(|d| (d.rect.x, d.rect.y, d.index))
            .collect();
        assert_eq!(
            order,
            [
                (100.0, 0.0, 0),
                (-100.0, -100.0, 1),
                (-100.0, 0.0, 2),
                (200.0, 0.0, 3)
            ]
        );
        let mut tagged = vec![
            (display(50.0, 0.0, false), "b"),
            (display(0.0, 0.0, false), "a"),
        ];
        order_displays(&mut tagged);
        assert_eq!((tagged[0].1, tagged[0].0.index), ("a", 0));
    }
}
