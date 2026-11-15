//! macOS and Windows: screenshots and windows through xcap, input through
//! enigo. Both use the same global coordinates: points on macOS, pixels on
//! Windows.

use super::{Capture, Desktop, Display, Input, Rect, WindowInfo, enigo_input::EnigoInput};

pub struct XcapDesktop {
    input: EnigoInput,
}

impl XcapDesktop {
    pub fn open() -> Result<Self, String> {
        Ok(Self {
            input: EnigoInput::open()?,
        })
    }
}

fn err(e: impl std::fmt::Display) -> String {
    format!("Girard couldn't read the screen: {e}")
}

fn monitors() -> Result<Vec<(Display, xcap::Monitor)>, String> {
    let mut monitors: Vec<(Display, xcap::Monitor)> = xcap::Monitor::all()
        .map_err(err)?
        .into_iter()
        .filter_map(|m| {
            let rect = Rect {
                x: f64::from(m.x().ok()?),
                y: f64::from(m.y().ok()?),
                width: f64::from(m.width().ok()?),
                height: f64::from(m.height().ok()?),
            };
            let primary = m.is_primary().unwrap_or(false);
            Some((
                Display {
                    index: 0,
                    rect,
                    primary,
                },
                m,
            ))
        })
        .collect();
    // The primary display first, then left to right.
    monitors.sort_by(|(a, _), (b, _)| {
        b.primary
            .cmp(&a.primary)
            .then(a.rect.x.total_cmp(&b.rect.x))
            .then(a.rect.y.total_cmp(&b.rect.y))
    });
    for (index, (display, _)) in monitors.iter_mut().enumerate() {
        display.index = index;
    }
    Ok(monitors)
}

/// The windows on screen, topmost first.
pub fn windows_now() -> Result<Vec<WindowInfo>, String> {
    Ok(xcap::Window::all()
        .map_err(err)?
        .into_iter()
        .filter(|w| !w.is_minimized().unwrap_or(false))
        .filter_map(|w| {
            let rect = Rect {
                x: f64::from(w.x().ok()?),
                y: f64::from(w.y().ok()?),
                width: f64::from(w.width().ok()?),
                height: f64::from(w.height().ok()?),
            };
            if rect.width < 1.0 || rect.height < 1.0 {
                return None;
            }
            let app = w.app_name().unwrap_or_default();
            Some(WindowInfo {
                shell: crate::computer_use::policy::is_shell_app(&app),
                app,
                pid: w.pid().unwrap_or(0),
                rect,
                focused: w.is_focused().unwrap_or(false),
            })
        })
        .collect())
}

impl Desktop for XcapDesktop {
    fn displays(&mut self) -> Result<Vec<Display>, String> {
        Ok(monitors()?.into_iter().map(|(d, _)| d).collect())
    }

    fn capture(&mut self, display: &Display) -> Result<Capture, String> {
        let (_, monitor) = monitors()?
            .into_iter()
            .find(|(d, _)| d.rect == display.rect)
            .ok_or("That display is gone.")?;
        Ok(Capture {
            image: monitor.capture_image().map_err(err)?,
        })
    }

    fn windows(&mut self) -> Result<Option<Vec<WindowInfo>>, String> {
        windows_now().map(Some)
    }

    fn input(&mut self, input: &Input) -> Result<(), String> {
        self.input.input(input)
    }
}

/// Screen Recording and Accessibility, which macOS asks the user to grant.
#[cfg(target_os = "macos")]
pub fn macos_permissions() -> Result<(), super::Preflight> {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGPreflightScreenCaptureAccess() -> bool;
        fn CGRequestScreenCaptureAccess() -> bool;
    }
    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXIsProcessTrusted() -> bool;
    }
    let mut missing = Vec::new();
    // SAFETY: plain queries without arguments.
    unsafe {
        if !CGPreflightScreenCaptureAccess() {
            // Adds Girard to the list in System Settings.
            CGRequestScreenCaptureAccess();
            missing.push("Screen Recording");
        }
        if !AXIsProcessTrusted() {
            missing.push("Accessibility");
        }
    }
    if missing.is_empty() {
        return Ok(());
    }
    let settings_url = if missing.contains(&"Screen Recording") {
        "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
    } else {
        "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
    };
    Err(super::Preflight::Permissions {
        missing,
        settings_url,
    })
}
