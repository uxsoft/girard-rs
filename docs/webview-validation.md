# Embedded browser: validation checklist

The acceptance checks for the canvas browser
([`gpui_web`](https://github.com/uxsoft/gpui-web)), and what has been run
where. Tools:

- `cargo run --release --example bench -- [seconds]` in `gpui_web`: a page that
  scrolls and animates itself; logs presented frames per second and the
  longest gap (`GPUI_WEB_STATS=1` does the same in any app).
- `cargo run --release --example browser -- URL [--popover]
  [--click X,Y]`: a minimal browser; `--click` clicks through GPUI's input
  path after five seconds.
- `cargo test -p girard browser_preview -- --ignored`,
  `cargo test -p girard browser_agent_tools -- --ignored` and
  `cargo test -p girard browser_popups -- --ignored` (after
  `cargo build -p girard`; Linux only), one at a time.
- A physical-resolution capture of the outputs (ext-image-copy-capture) for
  pixel checks; `cosmic-screenshot` and most portals save logical-size
  images, which can't show resampling.

Linux results are from Linux 7.2, COSMIC on Wayland, two 3840×2160 outputs at
150 % (60 Hz, later 144 Hz), NVIDIA RTX 4080 SUPER driving the compositor,
Chromium on the AMD iGPU (see `docs/webview-spikes.md` in `gpui_web`).

| Check | Linux (Wayland, COSMIC) | Other Linux compositors | Windows | macOS |
|---|---|---|---|---|
| Scrolling + CSS animation at the display rate | ✅ 61 fps at 60 Hz, longest gap 17–18 ms (bench); 145 fps at 144 Hz (WebGL aquarium, until the iGPU tops out at ~86 fps) | ☐ GNOME, KDE, Sway, Hyprland | ☐ | ☐ |
| Input-to-photon within ~1 frame of Chrome | ☐ (needs a camera or `wp_presentation` timing) | ☐ | ☐ | ☐ |
| Pixel-exact text at 1.0 / 1.25 / 1.5 / 2.0 | ✅ 1.5: a device-pixel checker comes out exactly black/white per physical pixel (600×400 region, 2 colors). ☐ 1.0, 1.25, 2.0 (needs changing the display scale) | ☐ | ☐ | ☐ |
| No tearing in fast scroll and 60 fps video | ✅ scroll (Wayland is tear-free; frames are copied into our own buffers). ☐ YouTube | ☐ | ☐ | ☐ |
| GPUI popover, tooltip, context menu over the page | ✅ popover and translucent strip over the page; Girard's context menu is a GPUI menu | ☐ | ☐ (spike S2) | ☐ |
| Clicks on an overlay never reach the page | ✅ by design: GPUI gets all input and hit-tests overlays (`browser` example's popover strip) | ☐ | ☐ (child windows are transparent to the mouse; spike S2 counts clicks) | ☐ |
| Resize: page and chrome aligned within a frame | ✅ the subsurface moves with GPUI's commit; the page is stretched for at most one frame until Chromium's new frame | ☐ | ☐ | ☐ |
| `<select>` dropdowns | ✅ (`--click` on a select: the popup is drawn over the page) | ☐ | ☐ | ☐ |
| Clicks and typing reach the page | ✅ `browser_preview` (button click, typing into an input) | | | |
| IME (Japanese, Czech) and non-US layouts, dead keys | ☐ (needs a person at the keyboard) | ☐ | ☐ | ☐ |
| Copy and paste | ✅ `browser_preview` copies a selection to the clipboard and pastes from it. On Linux they go through GPUI: off-screen, Chromium's own clipboard can't reach the system's, so clipboard writes a page makes itself (`navigator.clipboard`, "copy" buttons) don't arrive there | ☐ | ☐ | ☐ |
| WebGL and video decode on the GPU | ✅ `chrome://gpu`: canvas, compositing, rasterization, video decode, WebGL, WebGPU hardware accelerated | ☐ | ☐ | ☐ |
| No memory growth | ✅ 2 minutes of continuous scroll + animation: 1088 → 1097 MB across 8 processes, flat after the first minute. ☐ 30 minutes of navigation | ☐ | ☐ | ☐ |
| Clean shutdown, no orphaned processes | ✅ none left after the example exits | ☐ | ☐ | ☐ |
| Agents drive only their own pages | ✅ `browser_agent_tools` (chrome-devtools-mcp: new_page opens a canvas tab, list_pages hides the user's page, snapshot, click, evaluate) | | | |
| Sign-in popups (`window.open`, `postMessage` to the opener, `window.close`), with and without an agent connected; an agent sees its own pages' popups | ✅ `browser_popups` (Debian 12 aarch64 in a container, Xvfb, `GPUI_WEB_PRESENTER=cpu`). With the agents' root auto-attach forwarded to Chromium, popups never loaded | | | ☐ (by hand: SSO login on sso.contoso.com, a Backstage popup) |

Not runnable here and left to a person with the hardware: everything in the
Windows and macOS columns (start with spikes S2, `spike_windows_hole`, and S3,
running `Girard.app` from `mise run bundle`), other compositors, NVIDIA as the
only GPU (pages then go through the CPU into the same subsurface), and X11
(`GPUI_WEB_PRESENTER=cpu` runs that path on Wayland: 60 fps in the bench).

## Measurements (Linux x86_64, release build)

| What | Size |
|---|---|
| `libcef.so`, stripped | 260 MB |
| `girard`, stripped | 104 MB |
| Chromium's data (paks, ICU, V8 snapshot, en-US locale, SwiftShader) | ~40 MB |
| Installed (`/usr`) | 404 MB |
| Tarball (gzip) | 165 MB |

Chromium adds about 300 MB installed and about 115 MB to the download.
`libcef.so` as downloaded (minimal distribution, with symbols) is 1.45 GB;
the packaging strips it.

Cold start to the first page frame (example.com, `browser` example, warm
disk): 430–660 ms after `gpui_web::init`, including the network fetch.
