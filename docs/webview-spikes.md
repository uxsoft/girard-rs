# Embedded browser: feasibility spikes

The canvas browser embeds Chromium through CEF (`crates/gpui_web`). Before
building it, these spikes checked the assumptions the design rests on. Each
spike is an example in `crates/gpui_web/examples/` and can be re-run after a
GPUI or CEF bump.

Pinned versions: GPUI `gpui-pre =0.3.8` (via `gpui-kit 0.7.1`), CEF
`154.0.34` (Chromium 154.0.8037.98, `cef =154.5.0`).

Test machine: Linux 7.2 (CachyOS), COSMIC (cosmic-comp) on Wayland, two
3840×2160 outputs at 150 %, NVIDIA RTX 4080 SUPER (driver 615.71, renderD128,
drives the compositor) and AMD Raphael iGPU (renderD129).

## S1: Wayland hole-punch (`spike_wayland_hole`): works

A transparent GPUI window paints its background everywhere except a hole. A
`wl_subsurface` of our own, on GPUI's `wl_display` through
`Backend::from_foreign_display` with a private event queue, sits
`place_below` GPUI's surface in desync mode with an empty input region and a
`wp_viewport`.

- A1: GPUI's surface is premultiplied-alpha when the window background is
  `Transparent`; the subsurface shows through the hole.
- A2: `gpui::Window` implements `HasWindowHandle`/`HasDisplayHandle`; on
  Wayland they return the `wl_surface` and `wl_display`. `Window` also has an
  inherent `window_handle()` (GPUI's `AnyWindowHandle`), so call the trait
  method as `HasWindowHandle::window_handle(window)`.
- A GPUI popover draws over the subsurface, and a 50 % alpha fill blends with
  it. Input reaches GPUI.
- **Scale:** on this machine GPUI's `Window::scale_factor()` reports 2 while
  the compositor's fractional scale for the output is 1.5 (the subsurface's own
  `wp_fractional_scale_v1` says 1.5). The presenter therefore sizes buffers
  from its own fractional-scale object and never from GPUI's scale.
- Not checked here: GNOME, KDE, Sway, Hyprland (none installed); see
  `docs/webview-validation.md`. `cosmic-screenshot` saves logical-size images,
  so it cannot judge pixel exactness.

## S4: CEF OSR shared textures on Wayland (`spike_cef_dmabuf`): works, with a workaround

`OnAcceleratedPaint` delivers one plane, `CEF_COLOR_TYPE_BGRA_8888`,
modifier `0x0` (LINEAR), stride padded to a multiple of 64 pixels (800 px →
3328 bytes), coded size equal to the view rect. LINEAR buffers can be imported
on either GPU.

| Flags | GPU | Result |
|---|---|---|
| `--use-gl=angle --use-angle=vulkan --enable-features=Vulkan,DefaultANGLEVulkan,VulkanFromANGLE` | either render node | works (Chromium logs a harmless "wayland is not compatible with Vulkan" error) |
| no GL flags (ANGLE GL) | AMD | works |
| no GL flags, or `--use-angle=gl-egl` | NVIDIA | fails: "Unable to initialize SkSurface", no frames |

The runtime uses ANGLE on Vulkan with `--ozone-platform=wayland`.

- **Frame rate:** `windowless_frame_rate` above 60 is honored (120 and 144 fps
  measured), so the presenter sets it to the output's refresh rate and needs no
  external begin frames.
- **Scale (known CEF issue):** `CefScreenInfo.device_scale_factor` is asked
  for and ignored, at 1.25, 1.5, 2 and 3, in both shared-texture and software
  paths; `--force-device-scale-factor` doesn't help either. Buffers always
  match the view rect. Workaround, as in purego-cef2gtk: report a view rect in
  device pixels with scale 1 and set the page zoom to the scale
  (`zoom_level = ln(scale) / ln(1.2)`). Verified at 1.5: buffer 1200×900, CSS
  viewport 800×600, `devicePixelRatio` 1.5. Zoom must be re-applied after each
  navigation commits, and mouse coordinates are scaled to device pixels.

## S5: DevTools for agents (`spike_cef_devtools`): works

- `--remote-debugging-pipe` works in-process. The browser process moves a pipe
  pair onto fds 3 (Chromium reads) and 4 (Chromium writes) before
  `CefInitialize`, after `execute_process` (only the browser process). The fds
  must first be moved above 10, since `pipe2` itself may return 3 and 4.
- Browser-level `Target.*` works: `setDiscoverTargets`, `getTargets`,
  `attachToBrowserTarget`, `targetCreated`/`targetInfoChanged`/
  `targetDestroyed`, `Browser.getVersion`, `Browser.setDownloadBehavior`.
- `SendDevToolsMessage` with `Target.getTargetInfo` on a browser returns its
  own `targetId`, so Wisp knows which DevTools target each web view is.
- `Target.createTarget` makes a Chrome-style browser (it also creates
  `browser_ui` omnibox targets). The CDP proxy intercepts it and opens a web
  view instead, and the hub only tracks `page` targets.

## S2: Windows hole-punch (`spike_windows_hole`): to run on Windows

## S3: macOS CEF bootstrap (`spike_macos_cef`): to run on macOS
