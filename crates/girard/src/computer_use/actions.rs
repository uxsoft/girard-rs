//! What the worker thread does for the action tools: screenshots, scaled
//! and masked, and input checked against the approved apps.

use std::collections::{BTreeSet, HashMap};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use serde_json::Value;

use super::{
    desktop::{Desktop, Display, Input, STEP, WindowInfo},
    keys::Modifier,
    policy::{self, ShotMap},
};
use crate::local_server::{ComputerCall, mcp_content, png_block, text_block};

/// What the user approved, as the worker checks it.
#[derive(Clone, Debug)]
pub struct Grant {
    /// Normalized app names.
    pub apps: BTreeSet<String>,
    /// Whether Girard sees windows here, and so keeps the agent to the apps.
    pub enforce: bool,
    /// Girard's own process, whose windows are off-limits.
    pub own_pid: u32,
    /// The apps as the user approved them, for the agent.
    pub names: Vec<String>,
}

/// The desktop and what the worker remembers between calls.
pub struct WorkerState {
    pub desktop: Box<dyn Desktop>,
    pub displays: Vec<Display>,
    shots: HashMap<usize, ShotMap>,
    last_display: Option<usize>,
    /// Set once the session has ended.
    cancelled: Arc<AtomicBool>,
}

/// How many characters `type_text` sends at once, between checks that the
/// session still runs.
const TEXT_CHUNK: usize = 16;

impl WorkerState {
    pub fn new(mut desktop: Box<dyn Desktop>, cancelled: Arc<AtomicBool>) -> Result<Self, String> {
        let displays = desktop.displays()?;
        if displays.is_empty() {
            return Err("Girard found no displays.".into());
        }
        Ok(Self {
            desktop,
            displays,
            shots: HashMap::new(),
            last_display: None,
            cancelled,
        })
    }

    /// Whether the session ended, so nothing more may reach the desktop.
    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Sends `input` unless the session ended.
    fn input(&mut self, input: &Input) -> Result<(), String> {
        if self.cancelled() {
            return Err(super::ENDED.into());
        }
        self.desktop.input(input)
    }

    /// Presses `modifiers`, sends `inputs` a step apart, then releases the
    /// modifiers, also when an input fails or the session ends midway.
    fn with_modifiers(&mut self, modifiers: &[Modifier], inputs: &[Input]) -> Result<(), String> {
        let mut held = Vec::new();
        let mut result = Ok(());
        for &modifier in modifiers {
            result = self.input(&Input::Modifier {
                modifier,
                down: true,
            });
            if result.is_err() {
                break;
            }
            held.push(modifier);
        }
        if result.is_ok() {
            for input in inputs {
                result = self.input(input);
                if result.is_err() {
                    break;
                }
                std::thread::sleep(STEP / 2);
            }
        }
        // Releasing is safe after the end: it only lets go of keys pressed.
        for modifier in held.into_iter().rev() {
            self.desktop
                .input(&Input::Modifier {
                    modifier,
                    down: false,
                })
                .ok();
        }
        result
    }

    fn display(&self, index: Option<usize>) -> Result<Display, String> {
        let index = index.or(self.last_display).unwrap_or(0);
        self.displays.get(index).cloned().ok_or_else(|| {
            format!(
                "There is no display {index}; there are {} (0 to {}).",
                self.displays.len(),
                self.displays.len() - 1
            )
        })
    }

    fn shot(&self, display: Option<usize>) -> Result<ShotMap, String> {
        let display = self.display(display)?;
        self.shots.get(&display.index).copied().ok_or_else(|| {
            format!(
                "Take a screenshot of display {} first: coordinates are its pixels.",
                display.index
            )
        })
    }

    /// The windows on screen, once per action, where Girard checks them.
    fn windows(&mut self, grant: &Grant) -> Result<Vec<WindowInfo>, String> {
        if grant.enforce {
            Ok(self.desktop.windows()?.unwrap_or_default())
        } else {
            Ok(Vec::new())
        }
    }

    pub fn screenshot(&mut self, display: Option<usize>, grant: &Grant) -> Result<Value, String> {
        let display = self.display(display)?;
        let capture = self.desktop.capture(&display)?;
        let (width, height) = policy::fit(capture.image.width(), capture.image.height());
        let mut image = if (width, height) == capture.image.dimensions() {
            capture.image
        } else {
            image::imageops::resize(
                &capture.image,
                width,
                height,
                image::imageops::FilterType::Triangle,
            )
        };
        let map = ShotMap {
            display: display.rect,
            width,
            height,
        };
        if grant.enforce {
            let windows = self.windows(grant)?;
            policy::mask(&mut image, &map, &windows, &grant.apps, grant.own_pid);
        }
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .map_err(|e| format!("Girard couldn't encode the screenshot: {e}"))?;
        self.shots.insert(display.index, map);
        self.last_display = Some(display.index);
        let scope = if grant.enforce {
            format!(
                "You have access to {}; other windows are black.",
                grant.names.join(", ")
            )
        } else {
            "You have access to the whole desktop.".to_string()
        };
        Ok(mcp_content(vec![
            png_block(&png),
            text_block(format!(
                "Display {} of {}, {width}x{height} pixels. {scope}",
                display.index,
                self.displays.len()
            )),
        ]))
    }

    /// Where screenshot pixel `(x, y)` of `display` is, if the agent may
    /// act there among `windows`.
    fn target(
        &self,
        x: f64,
        y: f64,
        display: Option<usize>,
        windows: &[WindowInfo],
        grant: &Grant,
    ) -> Result<(f64, f64), String> {
        let (dx, dy) = self.shot(display)?.to_desktop(x, y)?;
        if grant.enforce {
            policy::check_point(windows, &grant.apps, grant.own_pid, dx, dy)?;
        }
        Ok((dx, dy))
    }

    fn check_focus(&mut self, grant: &Grant) -> Result<(), String> {
        if grant.enforce {
            let windows = self.windows(grant)?;
            policy::check_focus(&windows, &grant.apps, grant.own_pid)?;
        }
        Ok(())
    }

    pub fn act(&mut self, call: &ComputerCall, grant: &Grant) -> Result<Value, String> {
        let pointer = matches!(
            call,
            ComputerCall::Click { .. }
                | ComputerCall::MoveMouse { .. }
                | ComputerCall::Drag { .. }
                | ComputerCall::Scroll { .. }
        );
        let windows = if pointer {
            self.windows(grant)?
        } else {
            Vec::new()
        };
        let done = match call {
            ComputerCall::Screenshot { display } => return self.screenshot(*display, grant),
            ComputerCall::Click {
                x,
                y,
                button,
                clicks,
                modifiers,
                display,
            } => {
                let (dx, dy) = self.target(*x, *y, *display, &windows, grant)?;
                self.input(&Input::Move { x: dx, y: dy })?;
                std::thread::sleep(STEP);
                let mut inputs = Vec::new();
                for _ in 0..*clicks {
                    inputs.push(Input::Button {
                        button: *button,
                        down: true,
                    });
                    inputs.push(Input::Button {
                        button: *button,
                        down: false,
                    });
                }
                self.with_modifiers(modifiers, &inputs)?;
                format!("Clicked at ({x}, {y}).")
            }
            ComputerCall::MoveMouse { x, y, display } => {
                let (dx, dy) = self.target(*x, *y, *display, &windows, grant)?;
                self.input(&Input::Move { x: dx, y: dy })?;
                format!("Moved the pointer to ({x}, {y}).")
            }
            ComputerCall::Drag {
                from,
                to,
                button,
                display,
            } => {
                let start = self.target(from.0, from.1, *display, &windows, grant)?;
                let end = self.target(to.0, to.1, *display, &windows, grant)?;
                self.input(&Input::Move {
                    x: start.0,
                    y: start.1,
                })?;
                std::thread::sleep(STEP);
                self.input(&Input::Button {
                    button: *button,
                    down: true,
                })?;
                let steps = 8;
                let mut result = Ok(());
                for i in 1..=steps {
                    let t = f64::from(i) / f64::from(steps);
                    std::thread::sleep(STEP / 2);
                    result = self.input(&Input::Move {
                        x: start.0 + (end.0 - start.0) * t,
                        y: start.1 + (end.1 - start.1) * t,
                    });
                    if result.is_err() {
                        break;
                    }
                }
                std::thread::sleep(STEP);
                // Let go of the button even when the session ended midway.
                self.desktop
                    .input(&Input::Button {
                        button: *button,
                        down: false,
                    })
                    .ok();
                result?;
                format!(
                    "Dragged from ({}, {}) to ({}, {}).",
                    from.0, from.1, to.0, to.1
                )
            }
            ComputerCall::Scroll {
                x,
                y,
                dx,
                dy,
                display,
            } => {
                let (px, py) = self.target(*x, *y, *display, &windows, grant)?;
                self.input(&Input::Move { x: px, y: py })?;
                std::thread::sleep(STEP);
                self.input(&Input::Scroll { dx: *dx, dy: *dy })?;
                format!("Scrolled at ({x}, {y}).")
            }
            ComputerCall::TypeText { text } => {
                self.check_focus(grant)?;
                let chars: Vec<char> = text.chars().collect();
                for chunk in chars.chunks(TEXT_CHUNK) {
                    self.input(&Input::Text(chunk.iter().collect()))?;
                }
                format!("Typed {} characters.", chars.len())
            }
            ComputerCall::PressKeys { combo } => {
                self.check_focus(grant)?;
                self.with_modifiers(
                    &combo.modifiers,
                    &[
                        Input::Key {
                            key: combo.key,
                            down: true,
                        },
                        Input::Key {
                            key: combo.key,
                            down: false,
                        },
                    ],
                )?;
                "Pressed the keys.".to_string()
            }
            ComputerCall::ListApps | ComputerCall::RequestAccess { .. } | ComputerCall::Stop => {
                return Err("That isn't an action.".into());
            }
        };
        Ok(mcp_content(vec![text_block(done)]))
    }
}

#[cfg(test)]
pub(crate) mod fake {
    //! A desktop that records its input, for tests.

    use std::sync::{Arc, Mutex};

    use super::super::desktop::{Capture, Desktop, Display, Input, Rect, WindowInfo};

    #[derive(Clone, Default)]
    pub struct FakeDesktop {
        pub inputs: Arc<Mutex<Vec<Input>>>,
        pub windows: Option<Vec<WindowInfo>>,
    }

    pub fn display() -> Display {
        Display {
            index: 0,
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 2000.0,
                height: 1000.0,
            },
            primary: true,
        }
    }

    impl Desktop for FakeDesktop {
        fn displays(&mut self) -> Result<Vec<Display>, String> {
            Ok(vec![display()])
        }

        fn capture(&mut self, _: &Display) -> Result<Capture, String> {
            Ok(Capture {
                image: image::RgbaImage::from_pixel(3000, 1500, image::Rgba([120, 120, 120, 255])),
            })
        }

        fn windows(&mut self) -> Result<Option<Vec<WindowInfo>>, String> {
            Ok(self.windows.clone())
        }

        fn input(&mut self, input: &Input) -> Result<(), String> {
            self.inputs.lock().unwrap().push(input.clone());
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::FakeDesktop;
    use super::*;
    use crate::computer_use::desktop::{Button, Rect, WindowInfo};
    use crate::computer_use::keys::{Combo, Key, Modifier};

    fn grant(apps: &[&str], enforce: bool) -> Grant {
        Grant {
            apps: apps.iter().map(|a| policy::normalize(a)).collect(),
            enforce,
            own_pid: 7,
            names: apps.iter().map(|a| a.to_string()).collect(),
        }
    }

    fn kate() -> WindowInfo {
        WindowInfo {
            app: "Kate".into(),
            pid: 3,
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 1000.0,
                height: 1000.0,
            },
            focused: true,
            shell: false,
        }
    }

    #[test]
    fn screenshots_scale_and_map_back() {
        let desktop = FakeDesktop {
            windows: Some(vec![kate()]),
            ..Default::default()
        };
        let inputs = desktop.inputs.clone();
        let mut state = WorkerState::new(Box::new(desktop), Arc::default()).unwrap();
        let grant = grant(&["Kate"], true);
        let click_at = |x: f64| ComputerCall::Click {
            x,
            y: 100.0,
            button: Button::Left,
            clicks: 2,
            modifiers: vec![Modifier::Shift],
            display: None,
        };
        let click = click_at(100.0);
        assert!(
            state
                .act(&click, &grant)
                .unwrap_err()
                .contains("screenshot")
        );

        let shot = state.screenshot(None, &grant).unwrap();
        let blocks = shot["$mcp_content"].as_array().unwrap();
        assert_eq!(blocks[0]["type"], "image");
        assert!(blocks[1]["text"].as_str().unwrap().contains("1456x728"));

        state.act(&click, &grant).unwrap();
        let recorded = inputs.lock().unwrap().clone();
        // 100 screenshot pixels are 2000/1456 desktop pixels each.
        let Input::Move { x, .. } = recorded[0] else {
            panic!("{recorded:?}")
        };
        assert!((x - 137.36).abs() < 0.01, "{x}");
        assert_eq!(
            recorded[1],
            Input::Modifier {
                modifier: Modifier::Shift,
                down: true
            }
        );
        assert_eq!(recorded.len(), 1 + 2 + 4);

        // The right half of the screen is the desktop, which Kate's grant doesn't cover.
        let outside = click_at(1200.0);
        assert!(state.act(&outside, &grant).unwrap_err().contains("desktop"));
        // Without enforcement, the whole desktop is the agent's.
        assert!(state.act(&outside, &self::grant(&["Kate"], false)).is_ok());
    }

    #[test]
    fn typing_needs_an_approved_app_in_focus() {
        let desktop = FakeDesktop {
            windows: Some(vec![kate()]),
            ..Default::default()
        };
        let mut state = WorkerState::new(Box::new(desktop), Arc::default()).unwrap();
        let keys = ComputerCall::PressKeys {
            combo: Combo {
                modifiers: vec![Modifier::Ctrl],
                key: Key::Char('s'),
            },
        };
        assert!(state.act(&keys, &grant(&["Kate"], true)).is_ok());
        assert!(
            state
                .act(&keys, &grant(&["Firefox"], true))
                .unwrap_err()
                .contains("Kate has focus")
        );
        assert!(
            state
                .act(
                    &ComputerCall::TypeText { text: "hi".into() },
                    &grant(&["Kate"], true)
                )
                .is_ok()
        );
        assert!(
            state
                .act(
                    &ComputerCall::Screenshot { display: Some(3) },
                    &grant(&["Kate"], true)
                )
                .unwrap_err()
                .contains("no display 3")
        );
    }
}
