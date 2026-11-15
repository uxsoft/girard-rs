//! What the agent may touch and see: matching app names, warnings for apps
//! with broad reach, checking a point or the focused window against the
//! approved apps, blacking out the rest of a screenshot, and mapping
//! screenshot pixels to the desktop.

use std::collections::BTreeSet;

use super::desktop::{Rect, WindowInfo};

/// An app name reduced for comparison: lowercase letters and digits, without
/// `.exe`/`.app` or a reverse-DNS prefix, so "Google Chrome",
/// "google-chrome" and "chrome.exe" don't all have to be spelled the same.
pub fn normalize(name: &str) -> String {
    let lower = name.trim().to_lowercase();
    let lower = lower
        .strip_suffix(".exe")
        .or_else(|| lower.strip_suffix(".app"))
        .unwrap_or(&lower);
    let last = if lower.matches('.').count() >= 2 {
        lower.rsplit('.').next().unwrap_or(lower)
    } else {
        lower
    };
    last.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// Whether `app` is one of the `approved` (normalized) names.
pub fn approved(approved: &BTreeSet<String>, app: &str) -> bool {
    let app = normalize(app);
    !app.is_empty() && approved.contains(&app)
}

/// Whether `app` is Girard itself, which the agent never gets.
pub fn is_girard(app: &str) -> bool {
    normalize(app) == "girard"
}

/// What approving an app grants beyond the app itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Warning {
    Shell,
    Files,
    Settings,
}

impl Warning {
    pub fn label(self) -> &'static str {
        match self {
            Warning::Shell => "Equivalent to shell access",
            Warning::Files => "Can read or write any file",
            Warning::Settings => "Can change system settings",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Warning::Shell => "shell",
            Warning::Files => "files",
            Warning::Settings => "settings",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        [Warning::Shell, Warning::Files, Warning::Settings]
            .into_iter()
            .find(|w| w.id() == id)
    }
}

const SHELL_APPS: &[&str] = &[
    "terminal",
    "iterm",
    "iterm2",
    "warp",
    "alacritty",
    "kitty",
    "wezterm",
    "weztermgui",
    "ghostty",
    "konsole",
    "gnometerminal",
    "gnometerminalserver",
    "ptyxis",
    "xterm",
    "urxvt",
    "tilix",
    "terminator",
    "yakuake",
    "windowsterminal",
    "cmd",
    "powershell",
    "pwsh",
    "code",
    "vscode",
    "visualstudiocode",
    "codeinsiders",
    "cursor",
    "windsurf",
    "zed",
    "zeditor",
    "idea",
    "intellijidea",
    "pycharm",
    "webstorm",
    "rider",
    "clion",
    "goland",
    "rustrover",
    "androidstudio",
    "xcode",
    "sublimetext",
    "emacs",
    "gvim",
    "nvim",
    "neovide",
];

const FILE_APPS: &[&str] = &[
    "finder",
    "explorer",
    "windowsexplorer",
    "fileexplorer",
    "dolphin",
    "nautilus",
    "files",
    "thunar",
    "nemo",
    "pcmanfm",
    "pcmanfmqt",
    "caja",
];

const SETTINGS_APPS: &[&str] = &[
    "systemsettings",
    "systempreferences",
    "settings",
    "controlpanel",
    "gnomecontrolcenter",
    "systemsettings5",
    "kcmshell6",
    "kcmshell5",
];

/// Desktop shells: the desktop, docks, panels and menu bars.
const SHELL_UI_APPS: &[&str] = &[
    "dock",
    "windowserver",
    "plasmashell",
    "gnomeshell",
    "xfce4panel",
    "xfdesktop",
    "progman",
    "shellexperiencehost",
    "startmenuexperiencehost",
];

pub fn warning(app: &str) -> Option<Warning> {
    let app = normalize(app);
    if SHELL_APPS.contains(&app.as_str()) {
        Some(Warning::Shell)
    } else if FILE_APPS.contains(&app.as_str()) {
        Some(Warning::Files)
    } else if SETTINGS_APPS.contains(&app.as_str()) {
        Some(Warning::Settings)
    } else {
        None
    }
}

/// Whether `app` draws the desktop, a dock, a panel or the menu bar.
pub fn is_shell_app(app: &str) -> bool {
    SHELL_UI_APPS.contains(&normalize(app).as_str())
}

/// Whether a window titled `title` of `app` is part of the desktop shell.
/// Windows Explorer is both the shell and the file manager: its taskbar is
/// untitled and its desktop is "Program Manager", while its folder windows
/// carry the folder's name.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub fn is_shell_window(app: &str, title: &str) -> bool {
    let explorer = matches!(
        normalize(app).as_str(),
        "explorer" | "windowsexplorer" | "fileexplorer"
    );
    is_shell_app(app) || (explorer && (title.trim().is_empty() || title == "Program Manager"))
}

/// Whether the approved apps include one that owns the desktop and docks:
/// a file manager, as approving Finder lets Claude click the Dock.
fn shell_approved(approved: &BTreeSet<String>) -> bool {
    approved
        .iter()
        .any(|a| FILE_APPS.contains(&a.as_str()) || SHELL_UI_APPS.contains(&a.as_str()))
}

/// Who may get a window's pixels and clicks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Access {
    Yes,
    No,
    Girard,
}

fn access(
    window: &WindowInfo,
    approved_apps: &BTreeSet<String>,
    own_pid: u32,
    focused_ok: bool,
) -> Access {
    if (own_pid != 0 && window.pid == own_pid) || is_girard(&window.app) {
        Access::Girard
    } else if approved(approved_apps, &window.app) {
        Access::Yes
    } else if window.shell || is_shell_app(&window.app) {
        // The macOS menu bar belongs to the frontmost app.
        let menu_bar = normalize(&window.app) == "windowserver" && focused_ok;
        if shell_approved(approved_apps) || menu_bar {
            Access::Yes
        } else {
            Access::No
        }
    } else {
        Access::No
    }
}

/// The window that gets typing: the focused one, or the topmost app window
/// where no window says it has focus.
fn focused(windows: &[WindowInfo]) -> Option<&WindowInfo> {
    windows
        .iter()
        .find(|w| w.focused)
        .or_else(|| windows.iter().find(|w| !w.shell && !is_shell_app(&w.app)))
}

fn focused_approved(windows: &[WindowInfo], approved_apps: &BTreeSet<String>) -> bool {
    focused(windows).is_some_and(|w| approved(approved_apps, &w.app))
}

/// What a click at `(x, y)` (input space) would land on, if the agent may
/// click there.
pub fn check_point(
    windows: &[WindowInfo],
    approved_apps: &BTreeSet<String>,
    own_pid: u32,
    x: f64,
    y: f64,
) -> Result<(), String> {
    let focused_ok = focused_approved(windows, approved_apps);
    match windows.iter().find(|w| w.rect.contains(x, y)) {
        Some(window) => match access(window, approved_apps, own_pid, focused_ok) {
            Access::Yes => Ok(()),
            Access::Girard => Err(GIRARD_OFF_LIMITS.into()),
            Access::No => Err(format!(
                "That point is on {}, which you don't have access to. Ask with \
request_computer_access.",
                display_name(&window.app)
            )),
        },
        None if shell_approved(approved_apps) => Ok(()),
        None => Err(
            "That point is on the desktop, which you don't have access to. Ask for \
the file manager with request_computer_access to use the desktop."
                .into(),
        ),
    }
}

pub const GIRARD_OFF_LIMITS: &str = "Girard's own windows are off-limits.";

/// Whether typing would go to an approved app.
pub fn check_focus(
    windows: &[WindowInfo],
    approved_apps: &BTreeSet<String>,
    own_pid: u32,
) -> Result<(), String> {
    let Some(window) = focused(windows) else {
        return Err("No app window has focus. Click into an approved app first.".into());
    };
    match access(window, approved_apps, own_pid, false) {
        Access::Yes => Ok(()),
        Access::Girard => Err(GIRARD_OFF_LIMITS.into()),
        Access::No => Err(format!(
            "{} has focus, and you don't have access to it. Click into an approved app first, \
or ask with request_computer_access.",
            display_name(&window.app)
        )),
    }
}

fn display_name(app: &str) -> &str {
    if app.trim().is_empty() {
        "an unnamed window"
    } else {
        app
    }
}

/// How a screenshot's pixels map to its display.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShotMap {
    pub display: Rect,
    pub width: u32,
    pub height: u32,
}

impl ShotMap {
    /// The input-space point at screenshot pixel `(x, y)`.
    pub fn to_desktop(self, x: f64, y: f64) -> Result<(f64, f64), String> {
        // Half-open: the screenshot's width is already the next display.
        if !(0.0..f64::from(self.width)).contains(&x) || !(0.0..f64::from(self.height)).contains(&y)
        {
            return Err(format!(
                "({x}, {y}) is outside the {}x{} screenshot.",
                self.width, self.height
            ));
        }
        Ok((
            self.display.x + x * self.display.width / f64::from(self.width),
            self.display.y + y * self.display.height / f64::from(self.height),
        ))
    }

    /// `rect` (input space) in screenshot pixels, clipped to the screenshot:
    /// `(x0, y0, x1, y1)`, ends exclusive.
    fn to_shot(self, rect: &Rect) -> (u32, u32, u32, u32) {
        let sx = f64::from(self.width) / self.display.width;
        let sy = f64::from(self.height) / self.display.height;
        let clip = |v: f64, max: u32| v.round().clamp(0.0, f64::from(max)) as u32;
        (
            clip((rect.x - self.display.x) * sx, self.width),
            clip((rect.y - self.display.y) * sy, self.height),
            clip((rect.x + rect.width - self.display.x) * sx, self.width),
            clip((rect.y + rect.height - self.display.y) * sy, self.height),
        )
    }
}

/// The size a `width` by `height` screenshot is scaled down to: at most
/// 1456 pixels on the long edge and 1.15 megapixels, never scaled up.
pub fn fit(width: u32, height: u32) -> (u32, u32) {
    let (w, h) = (f64::from(width.max(1)), f64::from(height.max(1)));
    let scale = (1456.0 / w.max(h))
        .min((1_150_000.0 / (w * h)).sqrt())
        .min(1.0);
    (
        ((w * scale).floor() as u32).max(1),
        ((h * scale).floor() as u32).max(1),
    )
}

/// Blacks out what the agent may not see in `image`, a screenshot laid out
/// by `map`: windows of apps it hasn't been approved for, and Girard's own.
pub fn mask(
    image: &mut image::RgbaImage,
    map: &ShotMap,
    windows: &[WindowInfo],
    approved_apps: &BTreeSet<String>,
    own_pid: u32,
) {
    let (width, height) = (image.width(), image.height());
    debug_assert_eq!((width, height), (map.width, map.height));
    let focused_ok = focused_approved(windows, approved_apps);
    let background = shell_approved(approved_apps);
    let mut visible = vec![background; (width * height) as usize];
    // Bottom to top, so windows on top win.
    for window in windows.iter().rev() {
        let show = access(window, approved_apps, own_pid, focused_ok) == Access::Yes;
        let (x0, y0, x1, y1) = map.to_shot(&window.rect);
        for y in y0..y1.min(height) {
            let row = (y * width) as usize;
            visible[row + x0 as usize..row + x1.min(width) as usize].fill(show);
        }
    }
    for (pixel, show) in image.pixels_mut().zip(visible) {
        if !show {
            *pixel = image::Rgba([0, 0, 0, 255]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(app: &str, pid: u32, x: f64, y: f64, w: f64, h: f64) -> WindowInfo {
        WindowInfo {
            app: app.into(),
            pid,
            rect: Rect {
                x,
                y,
                width: w,
                height: h,
            },
            focused: false,
            shell: false,
        }
    }

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|n| normalize(n)).collect()
    }

    #[test]
    fn normalizes_app_names() {
        assert_eq!(normalize("Google Chrome"), "googlechrome");
        assert_eq!(normalize("firefox.exe"), "firefox");
        assert_eq!(normalize("Kate"), "kate");
        assert_eq!(normalize("org.kde.dolphin"), "dolphin");
        assert_eq!(normalize("Code.app"), "code");
        assert!(approved(&set(&["Firefox"]), "firefox"));
        assert!(!approved(&set(&["Firefox"]), ""));
        assert!(is_girard("Girard"));
    }

    #[test]
    fn warns_about_broad_apps() {
        assert_eq!(warning("iTerm2"), Some(Warning::Shell));
        assert_eq!(warning("Visual Studio Code"), Some(Warning::Shell));
        assert_eq!(warning("Finder"), Some(Warning::Files));
        assert_eq!(warning("org.kde.dolphin"), Some(Warning::Files));
        assert_eq!(warning("System Settings"), Some(Warning::Settings));
        assert_eq!(warning("Kate"), None);
        assert_eq!(Warning::from_id("files"), Some(Warning::Files));
        // Explorer's folder windows are the file manager, not the shell.
        assert!(!is_shell_app("explorer.exe"));
        assert!(!is_shell_window("explorer.exe", "Downloads"));
        assert!(is_shell_window("explorer.exe", ""));
        assert!(is_shell_window("Explorer", "Program Manager"));
        assert!(is_shell_window("Dock", "Dock"));
    }

    #[test]
    fn checks_points_against_the_topmost_window() {
        // Topmost first: Girard over Firefox over Kate.
        let windows = vec![
            window("Girard", 7, 0.0, 0.0, 100.0, 100.0),
            window("Firefox", 2, 50.0, 50.0, 200.0, 200.0),
            window("Kate", 3, 0.0, 0.0, 400.0, 400.0),
        ];
        let kate = set(&["Kate"]);
        assert_eq!(
            check_point(&windows, &kate, 7, 10.0, 10.0),
            Err(GIRARD_OFF_LIMITS.into())
        );
        assert!(
            check_point(&windows, &kate, 7, 120.0, 120.0)
                .unwrap_err()
                .contains("Firefox")
        );
        assert_eq!(check_point(&windows, &kate, 7, 300.0, 300.0), Ok(()));
        // The desktop needs the file manager.
        assert!(check_point(&windows, &kate, 7, 500.0, 500.0).is_err());
        assert_eq!(
            check_point(&windows, &set(&["Kate", "Dolphin"]), 7, 500.0, 500.0),
            Ok(())
        );
        // Girard by pid, whatever its name.
        let renamed = vec![window("girard-bin", 7, 0.0, 0.0, 10.0, 10.0)];
        assert!(check_point(&renamed, &set(&["girard-bin"]), 7, 1.0, 1.0).is_err());
    }

    #[test]
    fn shell_windows_need_the_file_manager_except_the_menu_bar() {
        let mut dock = window("Dock", 9, 0.0, 900.0, 1000.0, 100.0);
        dock.shell = true;
        let mut kate = window("Kate", 3, 0.0, 0.0, 500.0, 500.0);
        kate.focused = true;
        let menu = window("Window Server", 1, 0.0, 0.0, 1000.0, 25.0);
        let windows = vec![menu, dock, kate];
        assert!(check_point(&windows, &set(&["Kate"]), 0, 10.0, 950.0).is_err());
        assert!(check_point(&windows, &set(&["Kate", "Finder"]), 0, 10.0, 950.0).is_ok());
        assert!(check_point(&windows, &set(&["Kate"]), 0, 10.0, 10.0).is_ok());
        assert!(check_point(&windows, &set(&["Firefox"]), 0, 10.0, 10.0).is_err());
    }

    #[test]
    fn checks_focus() {
        let mut firefox = window("Firefox", 2, 0.0, 0.0, 10.0, 10.0);
        let kate = window("Kate", 3, 0.0, 0.0, 10.0, 10.0);
        firefox.focused = true;
        let windows = vec![kate.clone(), firefox];
        assert!(check_focus(&windows, &set(&["Kate"]), 0).is_err());
        assert!(check_focus(&windows, &set(&["Firefox"]), 0).is_ok());
        // No window says it has focus: the topmost one has it.
        assert!(check_focus(&[kate], &set(&["Kate"]), 0).is_ok());
        assert!(check_focus(&[], &set(&["Kate"]), 0).is_err());
    }

    #[test]
    fn maps_screenshot_pixels_to_the_desktop() {
        let map = ShotMap {
            display: Rect {
                x: 1920.0,
                y: 0.0,
                width: 2560.0,
                height: 1440.0,
            },
            width: 1280,
            height: 720,
        };
        assert_eq!(map.to_desktop(640.0, 360.0), Ok((3200.0, 720.0)));
        assert_eq!(map.to_desktop(0.0, 0.0), Ok((1920.0, 0.0)));
        assert!(map.to_desktop(1300.0, 10.0).is_err());
        // The edge is the next display's first pixel.
        assert!(map.to_desktop(1280.0, 10.0).is_err());
        assert!(map.to_desktop(10.0, 720.0).is_err());
        assert!(map.to_desktop(1279.5, 719.5).is_ok());
        assert!(map.to_desktop(-1.0, 10.0).is_err());
    }

    #[test]
    fn fits_screenshots() {
        assert_eq!(fit(1280, 800), (1280, 800));
        assert_eq!(fit(3456, 2234).0, 1333);
        let (w, h) = fit(3840, 2160);
        assert!(w <= 1456 && u64::from(w) * u64::from(h) <= 1_150_000);
        assert_eq!(fit(5000, 100), (1456, 29));
    }

    #[test]
    fn masks_what_isnt_approved() {
        let map = ShotMap {
            display: Rect {
                x: 0.0,
                y: 0.0,
                width: 20.0,
                height: 10.0,
            },
            width: 10,
            height: 5,
        };
        let mut image = image::RgbaImage::from_pixel(10, 5, image::Rgba([200, 200, 200, 255]));
        // Topmost first: Girard over Kate; Kate's left half sits on Firefox.
        let windows = vec![
            window("Girard", 7, 0.0, 0.0, 4.0, 4.0),
            window("Kate", 3, 0.0, 0.0, 10.0, 10.0),
            window("Firefox", 2, 0.0, 0.0, 20.0, 4.0),
        ];
        mask(&mut image, &map, &windows, &set(&["Kate"]), 7);
        let black = image::Rgba([0, 0, 0, 255]);
        let grey = image::Rgba([200, 200, 200, 255]);
        assert_eq!(*image.get_pixel(0, 0), black, "Girard");
        assert_eq!(*image.get_pixel(3, 3), grey, "Kate");
        assert_eq!(*image.get_pixel(7, 0), black, "Firefox");
        assert_eq!(*image.get_pixel(7, 4), black, "desktop");
    }
}
