//! X11: screenshots and windows over the X protocol, input through XTest.

use x11rb::{
    connection::Connection as _,
    protocol::{
        randr::ConnectionExt as _,
        xproto::{AtomEnum, ConnectionExt as _, ImageFormat, ImageOrder, MapState, Window},
    },
    rust_connection::RustConnection,
};

use super::{Capture, Desktop, Display, Input, Rect, WindowInfo, enigo_input::EnigoInput};

pub struct X11Desktop {
    x: Xorg,
    input: EnigoInput,
}

impl X11Desktop {
    pub fn open() -> Result<Self, String> {
        Ok(Self {
            x: Xorg::connect()?,
            input: EnigoInput::open()?,
        })
    }
}

impl Desktop for X11Desktop {
    fn displays(&mut self) -> Result<Vec<Display>, String> {
        self.x.displays()
    }

    fn capture(&mut self, display: &Display) -> Result<Capture, String> {
        self.x.capture(display)
    }

    fn windows(&mut self) -> Result<Option<Vec<WindowInfo>>, String> {
        self.x.windows().map(Some)
    }

    fn input(&mut self, input: &Input) -> Result<(), String> {
        self.input.input(input)
    }
}

/// The windows on screen, for `list_apps`.
pub fn windows_now() -> Result<Vec<WindowInfo>, String> {
    Xorg::connect()?.windows()
}

struct Xorg {
    conn: RustConnection,
    root: Window,
}

fn err(e: impl std::fmt::Display) -> String {
    format!("The X server didn't answer: {e}")
}

impl Xorg {
    fn connect() -> Result<Self, String> {
        let (conn, screen) = x11rb::connect(None).map_err(err)?;
        let root = conn.setup().roots[screen].root;
        Ok(Self { conn, root })
    }

    fn atom(&self, name: &str) -> Result<u32, String> {
        Ok(self
            .conn
            .intern_atom(false, name.as_bytes())
            .map_err(err)?
            .reply()
            .map_err(err)?
            .atom)
    }

    fn property32(&self, window: Window, atom: u32) -> Vec<u32> {
        self.conn
            .get_property(false, window, atom, AtomEnum::ANY, 0, 4096)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().map(|v| v.collect()))
            .unwrap_or_default()
    }

    fn displays(&self) -> Result<Vec<Display>, String> {
        let monitors = self
            .conn
            .randr_get_monitors(self.root, true)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.monitors)
            .unwrap_or_default();
        if monitors.is_empty() {
            let geometry = self
                .conn
                .get_geometry(self.root)
                .map_err(err)?
                .reply()
                .map_err(err)?;
            return Ok(vec![Display {
                index: 0,
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: f64::from(geometry.width),
                    height: f64::from(geometry.height),
                },
                primary: true,
            }]);
        }
        let mut displays: Vec<Display> = monitors
            .iter()
            .map(|m| Display {
                index: 0,
                rect: Rect {
                    x: f64::from(m.x),
                    y: f64::from(m.y),
                    width: f64::from(m.width),
                    height: f64::from(m.height),
                },
                primary: m.primary,
            })
            .collect();
        // The primary display first, then left to right.
        displays.sort_by(|a, b| {
            b.primary
                .cmp(&a.primary)
                .then(a.rect.x.total_cmp(&b.rect.x))
                .then(a.rect.y.total_cmp(&b.rect.y))
        });
        for (index, display) in displays.iter_mut().enumerate() {
            display.index = index;
        }
        Ok(displays)
    }

    fn capture(&self, display: &Display) -> Result<Capture, String> {
        let (width, height) = (display.rect.width as u16, display.rect.height as u16);
        let reply = self
            .conn
            .get_image(
                ImageFormat::Z_PIXMAP,
                self.root,
                display.rect.x as i16,
                display.rect.y as i16,
                width,
                height,
                !0,
            )
            .map_err(err)?
            .reply()
            .map_err(err)?;
        let setup = self.conn.setup();
        let bits = setup
            .pixmap_formats
            .iter()
            .find(|f| f.depth == reply.depth)
            .map(|f| f.bits_per_pixel)
            .unwrap_or(0);
        if bits != 32 || setup.image_byte_order != ImageOrder::LSB_FIRST {
            return Err(format!(
                "Girard can't read this X server's {bits}-bit screen images."
            ));
        }
        // BGRX, little-endian.
        let mut rgba = Vec::with_capacity(reply.data.len());
        for px in reply.data.as_chunks::<4>().0 {
            rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
        }
        let image = image::RgbaImage::from_raw(u32::from(width), u32::from(height), rgba)
            .ok_or("The X server sent a screen image of the wrong size.")?;
        Ok(Capture { image })
    }

    fn windows(&self) -> Result<Vec<WindowInfo>, String> {
        let stacking = self.atom("_NET_CLIENT_LIST_STACKING")?;
        let active = self.atom("_NET_ACTIVE_WINDOW")?;
        let pid_atom = self.atom("_NET_WM_PID")?;
        let state = self.atom("_NET_WM_STATE")?;
        let hidden = self.atom("_NET_WM_STATE_HIDDEN")?;
        let kind = self.atom("_NET_WM_WINDOW_TYPE")?;
        let shell_kinds = [
            self.atom("_NET_WM_WINDOW_TYPE_DESKTOP")?,
            self.atom("_NET_WM_WINDOW_TYPE_DOCK")?,
        ];
        let focused = self.property32(self.root, active).first().copied();
        let mut windows = Vec::new();
        // Bottom to top; listed topmost first.
        for client in self.property32(self.root, stacking).into_iter().rev() {
            if self.property32(client, state).contains(&hidden) {
                continue;
            }
            let frame = self.frame(client);
            let viewable = self
                .conn
                .get_window_attributes(frame)
                .ok()
                .and_then(|c| c.reply().ok())
                .is_some_and(|a| a.map_state == MapState::VIEWABLE);
            if !viewable {
                continue;
            }
            let Some(geometry) = self
                .conn
                .get_geometry(frame)
                .ok()
                .and_then(|c| c.reply().ok())
            else {
                continue;
            };
            let (x, y) = if frame == client {
                self.conn
                    .translate_coordinates(client, self.root, 0, 0)
                    .ok()
                    .and_then(|c| c.reply().ok())
                    .map(|r| (r.dst_x, r.dst_y))
                    .unwrap_or((geometry.x, geometry.y))
            } else {
                (geometry.x, geometry.y)
            };
            let border = f64::from(geometry.border_width) * 2.0;
            windows.push(WindowInfo {
                app: self.app_name(client),
                pid: self
                    .property32(client, pid_atom)
                    .first()
                    .copied()
                    .unwrap_or(0),
                rect: Rect {
                    x: f64::from(x),
                    y: f64::from(y),
                    width: f64::from(geometry.width) + border,
                    height: f64::from(geometry.height) + border,
                },
                focused: focused == Some(client),
                shell: self
                    .property32(client, kind)
                    .iter()
                    .any(|k| shell_kinds.contains(k)),
            });
        }
        Ok(windows)
    }

    /// The window manager's frame around `client`: its ancestor that is a
    /// child of the root.
    fn frame(&self, client: Window) -> Window {
        let mut window = client;
        for _ in 0..16 {
            let Some(tree) = self
                .conn
                .query_tree(window)
                .ok()
                .and_then(|c| c.reply().ok())
            else {
                break;
            };
            if tree.parent == self.root || tree.parent == 0 {
                break;
            }
            window = tree.parent;
        }
        window
    }

    /// `WM_CLASS`'s class, such as "firefox" or "kate".
    fn app_name(&self, window: Window) -> String {
        let value = self
            .conn
            .get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 1024)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.value)
            .unwrap_or_default();
        let mut parts = value
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| String::from_utf8_lossy(p).into_owned());
        let instance = parts.next();
        parts.next().or(instance).unwrap_or_default()
    }
}
