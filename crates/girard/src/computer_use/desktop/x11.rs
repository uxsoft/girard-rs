//! X11: screenshots and windows over the X protocol, input through XTest.

use x11rb::{
    connection::Connection as _,
    protocol::{
        randr::ConnectionExt as _,
        xproto::{
            Atom, AtomEnum, ConnectionExt as _, GetPropertyReply, ImageFormat, ImageOrder,
            MapState, Window, WindowClass,
        },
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
    atoms: Atoms,
}

/// The atoms the window list reads, interned once per connection.
struct Atoms {
    wm_state: Atom,
    active: Atom,
    pid: Atom,
    state: Atom,
    hidden: Atom,
    kind: Atom,
    desktop: Atom,
    dock: Atom,
}

fn err(e: impl std::fmt::Display) -> String {
    format!("The X server didn't answer: {e}")
}

/// `WM_CLASS`'s class, such as "firefox" or "kate", from its value.
fn class_name(value: &[u8]) -> String {
    let mut parts = value
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).into_owned());
    let instance = parts.next();
    parts.next().or(instance).unwrap_or_default()
}

impl Xorg {
    fn connect() -> Result<Self, String> {
        let (conn, screen) = x11rb::connect(None).map_err(err)?;
        let root = conn.setup().roots[screen].root;
        let names = [
            "WM_STATE",
            "_NET_ACTIVE_WINDOW",
            "_NET_WM_PID",
            "_NET_WM_STATE",
            "_NET_WM_STATE_HIDDEN",
            "_NET_WM_WINDOW_TYPE",
            "_NET_WM_WINDOW_TYPE_DESKTOP",
            "_NET_WM_WINDOW_TYPE_DOCK",
        ];
        // Sent together, answered together: one round trip.
        let cookies = names
            .iter()
            .map(|name| conn.intern_atom(false, name.as_bytes()).map_err(err))
            .collect::<Result<Vec<_>, _>>()?;
        let mut atoms = Vec::with_capacity(names.len());
        for cookie in cookies {
            atoms.push(cookie.reply().map_err(err)?.atom);
        }
        let atoms = Atoms {
            wm_state: atoms[0],
            active: atoms[1],
            pid: atoms[2],
            state: atoms[3],
            hidden: atoms[4],
            kind: atoms[5],
            desktop: atoms[6],
            dock: atoms[7],
        };
        Ok(Self { conn, root, atoms })
    }

    /// The values of `atom` on each of `windows`, asked for all at once.
    fn properties(
        &self,
        windows: &[Window],
        atom: Atom,
        kind: AtomEnum,
    ) -> Vec<Option<GetPropertyReply>> {
        let cookies: Vec<_> = windows
            .iter()
            .map(|&w| self.conn.get_property(false, w, atom, kind, 0, 1024).ok())
            .collect();
        cookies
            .into_iter()
            .map(|c| c.and_then(|c| c.reply().ok()).filter(|r| r.format != 0))
            .collect()
    }

    fn property32(&self, window: Window, atom: Atom) -> Vec<u32> {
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
        super::order_displays(&mut displays);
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

    /// Every window on screen, topmost first: the root's mapped children
    /// in stacking order, so override-redirect menus, popups and tooltips
    /// count as well as managed windows. Requests go out in batches.
    fn windows(&self) -> Result<Vec<WindowInfo>, String> {
        let a = &self.atoms;
        let tops = self
            .conn
            .query_tree(self.root)
            .map_err(err)?
            .reply()
            .map_err(err)?
            .children;
        let attributes: Vec<_> = tops
            .iter()
            .map(|&w| self.conn.get_window_attributes(w).ok())
            .collect();
        let geometries: Vec<_> = tops
            .iter()
            .map(|&w| self.conn.get_geometry(w).ok())
            .collect();
        // (top, override-redirect, rect), bottom to top.
        let mut shown = Vec::new();
        for ((&top, attributes), geometry) in tops.iter().zip(attributes).zip(geometries) {
            let attributes = attributes.and_then(|c| c.reply().ok());
            let geometry = geometry.and_then(|c| c.reply().ok());
            let (Some(attributes), Some(geometry)) = (attributes, geometry) else {
                continue;
            };
            if attributes.map_state != MapState::VIEWABLE
                || attributes.class == WindowClass::INPUT_ONLY
            {
                continue;
            }
            let border = f64::from(geometry.border_width) * 2.0;
            shown.push((
                top,
                attributes.override_redirect,
                Rect {
                    x: f64::from(geometry.x),
                    y: f64::from(geometry.y),
                    width: f64::from(geometry.width) + border,
                    height: f64::from(geometry.height) + border,
                },
            ));
        }
        // The client in each frame: the window carrying WM_STATE. A top
        // without it is a frame, unless it is an override-redirect popup.
        let top_ids: Vec<Window> = shown.iter().map(|(w, _, _)| *w).collect();
        let states = self.properties(&top_ids, a.wm_state, AtomEnum::ANY);
        let clients: Vec<Window> = shown
            .iter()
            .zip(states)
            .map(|(&(top, override_redirect, _), state)| {
                if state.is_some() || override_redirect {
                    top
                } else {
                    self.client_in(top).unwrap_or(top)
                }
            })
            .collect();
        let classes = self.properties(&clients, AtomEnum::WM_CLASS.into(), AtomEnum::STRING);
        let pids = self.properties(&clients, a.pid, AtomEnum::CARDINAL);
        let net_states = self.properties(&clients, a.state, AtomEnum::ATOM);
        let kinds = self.properties(&clients, a.kind, AtomEnum::ATOM);
        let transient = self.properties(
            &clients,
            AtomEnum::WM_TRANSIENT_FOR.into(),
            AtomEnum::WINDOW,
        );
        let focused = self.property32(self.root, a.active).first().copied();
        let atoms32 = |reply: &Option<GetPropertyReply>| -> Vec<u32> {
            reply
                .as_ref()
                .and_then(|r| r.value32().map(|v| v.collect()))
                .unwrap_or_default()
        };
        let mut windows = Vec::new();
        for (i, &(_, _, rect)) in shown.iter().enumerate() {
            if atoms32(&net_states[i]).contains(&a.hidden) {
                continue;
            }
            let mut app = classes[i]
                .as_ref()
                .map(|r| class_name(&r.value))
                .unwrap_or_default();
            let mut pid = atoms32(&pids[i]).first().copied().unwrap_or(0);
            // A popup without a name of its own belongs to the window it is for.
            if (app.is_empty() || pid == 0)
                && let Some(&owner) = atoms32(&transient[i]).first()
            {
                if app.is_empty() {
                    app = self.properties(&[owner], AtomEnum::WM_CLASS.into(), AtomEnum::STRING)[0]
                        .as_ref()
                        .map(|r| class_name(&r.value))
                        .unwrap_or_default();
                }
                if pid == 0 {
                    pid = self.property32(owner, a.pid).first().copied().unwrap_or(0);
                }
            }
            windows.push(WindowInfo {
                app,
                pid,
                rect,
                focused: focused == Some(clients[i]),
                shell: atoms32(&kinds[i])
                    .iter()
                    .any(|k| *k == a.desktop || *k == a.dock),
            });
        }
        // Bottom to top; listed topmost first.
        windows.reverse();
        Ok(windows)
    }

    /// The client window inside frame `top`: its nearest descendant with
    /// WM_STATE, a level or two down.
    fn client_in(&self, top: Window) -> Option<Window> {
        let mut level = vec![top];
        for _ in 0..3 {
            let trees: Vec<_> = level
                .iter()
                .map(|&w| self.conn.query_tree(w).ok())
                .collect();
            let children: Vec<Window> = trees
                .into_iter()
                .filter_map(|c| c.and_then(|c| c.reply().ok()))
                .flat_map(|t| t.children)
                .collect();
            if children.is_empty() {
                return None;
            }
            let states = self.properties(&children, self.atoms.wm_state, AtomEnum::ANY);
            if let Some((&client, _)) = children.iter().zip(&states).find(|(_, s)| s.is_some()) {
                return Some(client);
            }
            level = children;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_the_class_of_wm_class() {
        assert_eq!(super::class_name(b"kate\0kate\0"), "kate");
        assert_eq!(super::class_name(b"Navigator\0firefox\0"), "firefox");
        assert_eq!(super::class_name(b"solo\0"), "solo");
        assert_eq!(super::class_name(b""), "");
    }
}
