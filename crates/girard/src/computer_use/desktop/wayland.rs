//! Wayland, where apps can't see or drive the rest of the desktop: input
//! goes through a RemoteDesktop portal session (whose monitors' screen cast
//! streams place the pointer), screenshots through the Screenshot portal.
//! The desktop asks the user before either; a restore token saves asking
//! for remote control again until the user revokes it.

use ashpd::desktop::{
    PersistMode, Session,
    remote_desktop::{Axis, DeviceType, KeyState, RemoteDesktop, SelectDevicesOptions},
    screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType},
    screenshot::Screenshot,
};
use serde::{Deserialize, Serialize};

use super::{Button, Capture, Desktop, Display, Input, Rect, STEP, WindowInfo};
use crate::computer_use::keys::char_keysym;

/// The saved restore token.
const TOKEN_FILE: &str = "computer_use_portal.json";

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    restore_token: Option<String>,
}

/// A started stream's position, size and PipeWire node.
type StreamInfo = (Option<(i32, i32)>, Option<(i32, i32)>, u32);

/// Linux input event codes of the mouse buttons.
const BTN_LEFT: i32 = 0x110;
const BTN_RIGHT: i32 = 0x111;
const BTN_MIDDLE: i32 = 0x112;

pub struct WaylandDesktop {
    proxy: RemoteDesktop,
    session: Session<RemoteDesktop>,
    /// Each display with its stream's PipeWire node, which absolute pointer
    /// motion is relative to.
    streams: Vec<(Display, u32)>,
}

fn portal_error(e: ashpd::Error) -> String {
    match e {
        ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled) => {
            "The user declined the desktop's remote control dialog.".into()
        }
        e => format!("The desktop's remote control portal failed: {e}"),
    }
}

impl WaylandDesktop {
    pub fn open() -> Result<Self, String> {
        let token_path = crate::store::data_dir().join(TOKEN_FILE);
        let saved: Saved = std::fs::read(&token_path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let (proxy, session, streams, token) = futures::executor::block_on(async {
            let proxy = RemoteDesktop::new().await.map_err(portal_error)?;
            let screencast = Screencast::new().await.map_err(portal_error)?;
            let session = proxy
                .create_session(Default::default())
                .await
                .map_err(portal_error)?;
            proxy
                .select_devices(
                    &session,
                    SelectDevicesOptions::default()
                        .set_devices(DeviceType::Keyboard | DeviceType::Pointer)
                        .set_persist_mode(PersistMode::ExplicitlyRevoked)
                        .set_restore_token(saved.restore_token.as_deref()),
                )
                .await
                .map_err(portal_error)?;
            screencast
                .select_sources(
                    &session,
                    SelectSourcesOptions::default()
                        .set_cursor_mode(CursorMode::Hidden)
                        .set_sources(ashpd::enumflags2::BitFlags::from(SourceType::Monitor))
                        .set_multiple(true),
                )
                .await
                .map_err(portal_error)?;
            let started = proxy
                .start(&session, None, Default::default())
                .await
                .map_err(portal_error)?
                .response()
                .map_err(portal_error)?;
            let streams: Vec<StreamInfo> = started
                .streams()
                .iter()
                .map(|s| (s.position(), s.size(), s.pipe_wire_node_id()))
                .collect();
            let token = started.restore_token().map(str::to_string);
            Ok::<_, String>((proxy, session, streams, token))
        })?;
        if token.is_some() && token != saved.restore_token {
            let saved = Saved {
                restore_token: token,
            };
            if let Ok(bytes) = serde_json::to_vec(&saved)
                && let Err(e) = write_private(&token_path, &bytes)
            {
                tracing::warn!("saving the remote control restore token: {e}");
            }
        }
        let streams = displays_of(&streams);
        if streams.is_empty() {
            return Err("The desktop shared no screens with Girard.".into());
        }
        Ok(Self {
            proxy,
            session,
            streams,
        })
    }

    fn stream_at(&self, x: f64, y: f64) -> &(Display, u32) {
        self.streams
            .iter()
            .find(|(d, _)| d.rect.contains(x, y))
            .unwrap_or(&self.streams[0])
    }
}

/// Writes `bytes` to `path` readable by the user alone: the restore token
/// skips the desktop's remote control dialog.
fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    // `mode` applies only to a new file.
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    file.write_all(bytes)
}

/// The displays of the streams the portal started, primary (first) first.
fn displays_of(streams: &[StreamInfo]) -> Vec<(Display, u32)> {
    streams
        .iter()
        .filter_map(|(position, size, node)| {
            let (width, height) = (*size)?;
            let (x, y) = position.unwrap_or((0, 0));
            Some((x, y, width, height, *node))
        })
        .enumerate()
        .map(|(index, (x, y, width, height, node))| {
            (
                Display {
                    index,
                    rect: Rect {
                        x: f64::from(x),
                        y: f64::from(y),
                        width: f64::from(width),
                        height: f64::from(height),
                    },
                    primary: index == 0,
                },
                node,
            )
        })
        .collect()
}

/// Where `display` is in a screenshot of every display, `width` by
/// `height` pixels: the screenshot covers the displays' bounding box.
fn crop_of(displays: &[Rect], display: &Rect, width: u32, height: u32) -> (u32, u32, u32, u32) {
    let min_x = displays.iter().map(|r| r.x).fold(f64::INFINITY, f64::min);
    let min_y = displays.iter().map(|r| r.y).fold(f64::INFINITY, f64::min);
    let max_x = displays
        .iter()
        .map(|r| r.x + r.width)
        .fold(f64::NEG_INFINITY, f64::max);
    let max_y = displays
        .iter()
        .map(|r| r.y + r.height)
        .fold(f64::NEG_INFINITY, f64::max);
    let sx = f64::from(width) / (max_x - min_x).max(1.0);
    let sy = f64::from(height) / (max_y - min_y).max(1.0);
    let x = (((display.x - min_x) * sx).round() as u32).min(width.saturating_sub(1));
    let y = (((display.y - min_y) * sy).round() as u32).min(height.saturating_sub(1));
    let w = ((display.width * sx).round() as u32).clamp(1, width - x);
    let h = ((display.height * sy).round() as u32).clamp(1, height - y);
    (x, y, w, h)
}

fn file_path(uri: &str) -> Option<std::path::PathBuf> {
    let path = uri.strip_prefix("file://")?;
    let decoded = percent_encoding::percent_decode_str(path)
        .decode_utf8()
        .ok()?;
    Some(std::path::PathBuf::from(decoded.into_owned()))
}

impl Desktop for WaylandDesktop {
    fn displays(&mut self) -> Result<Vec<Display>, String> {
        Ok(self.streams.iter().map(|(d, _)| d.clone()).collect())
    }

    fn capture(&mut self, display: &Display) -> Result<Capture, String> {
        let uri = futures::executor::block_on(async {
            Screenshot::request()
                .interactive(false)
                .modal(false)
                .send()
                .await
                .and_then(|r| r.response())
                .map(|s| s.uri().as_str().to_string())
                .map_err(|e| match e {
                    ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled) => {
                        "The user declined the desktop's screenshot dialog.".to_string()
                    }
                    e => format!("The desktop's screenshot portal failed: {e}"),
                })
        })?;
        let path = file_path(&uri).ok_or_else(|| format!("The screenshot isn't a file: {uri}"))?;
        let image = image::open(&path)
            .map_err(|e| format!("Girard couldn't read the screenshot: {e}"))?
            .into_rgba8();
        // The portal saves each screenshot; it's Girard's to clean up.
        std::fs::remove_file(&path).ok();
        let rects: Vec<Rect> = self.streams.iter().map(|(d, _)| d.rect).collect();
        let (x, y, w, h) = crop_of(&rects, &display.rect, image.width(), image.height());
        let image = image::imageops::crop_imm(&image, x, y, w, h).to_image();
        Ok(Capture { image })
    }

    fn windows(&mut self) -> Result<Option<Vec<WindowInfo>>, String> {
        Ok(None)
    }

    fn input(&mut self, input: &Input) -> Result<(), String> {
        let proxy = &self.proxy;
        let session = &self.session;
        let moved = match input {
            Input::Move { x, y } => {
                let (display, node) = self.stream_at(*x, *y);
                Some((
                    *node,
                    (x - display.rect.x).clamp(0.0, display.rect.width - 1.0),
                    (y - display.rect.y).clamp(0.0, display.rect.height - 1.0),
                ))
            }
            _ => None,
        };
        futures::executor::block_on(async {
            match input {
                Input::Move { .. } => {
                    let (node, x, y) = moved.expect("a move");
                    proxy
                        .notify_pointer_motion_absolute(session, node, x, y, Default::default())
                        .await
                }
                Input::Button { button, down } => {
                    let code = match button {
                        Button::Left => BTN_LEFT,
                        Button::Right => BTN_RIGHT,
                        Button::Middle => BTN_MIDDLE,
                    };
                    proxy
                        .notify_pointer_button(session, code, state(*down), Default::default())
                        .await
                }
                Input::Scroll { dx, dy } => {
                    if *dy != 0 {
                        proxy
                            .notify_pointer_axis_discrete(
                                session,
                                Axis::Vertical,
                                *dy,
                                Default::default(),
                            )
                            .await?;
                    }
                    if *dx != 0 {
                        proxy
                            .notify_pointer_axis_discrete(
                                session,
                                Axis::Horizontal,
                                *dx,
                                Default::default(),
                            )
                            .await?;
                    }
                    Ok(())
                }
                Input::Modifier { modifier, down } => {
                    proxy
                        .notify_keyboard_keysym(
                            session,
                            modifier.keysym() as i32,
                            state(*down),
                            Default::default(),
                        )
                        .await
                }
                Input::Key { key, down } => {
                    proxy
                        .notify_keyboard_keysym(
                            session,
                            key.keysym() as i32,
                            state(*down),
                            Default::default(),
                        )
                        .await
                }
                Input::Text(text) => {
                    for c in text.chars() {
                        let keysym = char_keysym(c) as i32;
                        proxy
                            .notify_keyboard_keysym(
                                session,
                                keysym,
                                KeyState::Pressed,
                                Default::default(),
                            )
                            .await?;
                        proxy
                            .notify_keyboard_keysym(
                                session,
                                keysym,
                                KeyState::Released,
                                Default::default(),
                            )
                            .await?;
                        std::thread::sleep(STEP / 4);
                    }
                    Ok(())
                }
            }
        })
        .map_err(|e| format!("The input didn't go through: {e}"))
    }
}

fn state(down: bool) -> KeyState {
    if down {
        KeyState::Pressed
    } else {
        KeyState::Released
    }
}

impl Drop for WaylandDesktop {
    fn drop(&mut self) {
        let session = &self.session;
        futures::executor::block_on(async {
            session.close().await.ok();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crops_each_display_out_of_the_whole_screenshot() {
        let left = Rect {
            x: 0.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
        };
        let right = Rect {
            x: 1920.0,
            y: 0.0,
            width: 1280.0,
            height: 720.0,
        };
        // Scaled 2x: 6400 by 2160 pixels.
        assert_eq!(
            crop_of(&[left, right], &left, 6400, 2160),
            (0, 0, 3840, 2160)
        );
        assert_eq!(
            crop_of(&[left, right], &right, 6400, 2160),
            (3840, 0, 2560, 1440)
        );
        assert_eq!(crop_of(&[left], &left, 1920, 1080), (0, 0, 1920, 1080));
    }

    #[test]
    fn streams_become_displays() {
        let displays = displays_of(&[
            (Some((0, 0)), Some((1920, 1080)), 41),
            (None, None, 42),
            (Some((1920, 0)), Some((1280, 720)), 43),
        ]);
        assert_eq!(displays.len(), 2);
        assert_eq!(displays[1].0.index, 1);
        assert_eq!(displays[1].0.rect.x, 1920.0);
        assert_eq!(displays[1].1, 43);
        assert!(displays[0].0.primary);
    }

    #[test]
    fn the_restore_token_is_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(TOKEN_FILE);
        std::fs::write(&path, b"old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_private(&path, b"{}").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(std::fs::read(&path).unwrap(), b"{}");
    }

    #[test]
    fn decodes_file_uris() {
        assert_eq!(
            file_path("file:///home/u/Pictures/Screenshot%20at%201.png"),
            Some("/home/u/Pictures/Screenshot at 1.png".into())
        );
        assert_eq!(file_path("https://x"), None);
    }
}
