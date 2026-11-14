# gpui-fast evaluation

Whether moving Girard's GPUI to [gpui-fast](https://github.com/longbridge/gpui-fast)
makes the app faster, what it takes, and what it costs. Measured on
14 November 2026.

## What gpui-fast is

A fork of Zed's GPUI by Longbridge, who also make gpui-kit. Version 0.1.15 is
about 56,000 lines larger than gpui-pre 0.3.12, the Zed snapshot gpui-kit 0.9
uses otherwise. It adds:

- **Retained mode.** Every view, cached or not, records what it read while it
  was built: entities, globals, scroll and list state, hover, pointer
  position. On the next frame, a view whose inputs haven't changed is copied
  from the last frame instead of being rendered, laid out, prepainted and
  painted. Upstream GPUI reuses only `.cached()` views, and only until
  something notifies them.
- **Scroll layers.** A container that keeps scrolling is redrawn from cached
  GPU tiles.
- **Window composition** (opt-in, unused here). Native views can sit between
  GPUI's content and its overlays.

gpui-kit 0.9 has a `gpui-fast` feature that builds gpui-base, gpui-component
and the assets on it, through `extern crate gpui_fast as gpui`. gpui-kit 0.7,
which Girard used, can't use 0.1.15.

## What the switch took

Two commits, so the fork can be measured on its own:

1. **A: gpui-kit 0.7.1 → 0.9.1 (gpui-pre 0.3.8 → 0.3.12).** This was most of
   the work:
   - `KeyBinding::new` and `Keystroke::parse` reject `secondary-`.
     `key_binding` and `keystroke` in `main.rs` resolve it for the host OS.
   - `Modifiers::secondary` takes the app.
   - Resize handles carry their payload as itself, so drag and drop
     listeners name `T`, not `Rc<T>`. A listener naming `Rc<T>` compiles but
     never fires, which broke panel resizing until the tests caught it.
   - Menus skip their header when moved through by keyboard.
   - `ScrollWheelEvent` is renamed `ScrollEvent`.
2. **B: the `gpui-fast` feature.** Girard compiled unchanged. Two changes
   were still needed:
   - Home's spinners got a ticker of their own. They used to turn only
     because the root view re-rendered whenever anything redrew.
   - One test expected an uncached transcript to re-render on every
     keystroke, which retained mode no longer does.

### gpui_web (uxsoft/gpui-web, branch `gpui-fast`)

gpui_web pinned `gpui-pre =0.3.8`, so its types didn't mix with gpui-fast.
The branch moves it to 0.3.12 and adds a `gpui-fast` feature.

**Composition.** With gpui-fast's window composition off, every platform
behaviour the presenters rely on is unchanged:
- the Wayland surface, its alpha and opaque region;
- the DirectComposition target;
- the macOS layer tree;
- X11.

**Retained mode broke the hole bookkeeping.** Every frame, `HoleBackground`
cleared the list of holes, each page registered its own, and pages that
hadn't registered were taken off screen. Once views are replayed, the page
and the background no longer both run every frame. Pages could vanish, or
stay covered after reappearing.

**The fix, under `gpui-fast` only:**
- holes persist across frames;
- a guard in the page element's state takes the page off screen when the
  element leaves the tree;
- a hole that changes forces one full redraw.

**Not verified on a real window.** The agents' environment can't run the
browser in a live window. The browser needs a manual check on Wayland, X11,
macOS and Windows before merging. Two side notes:
- A page inside a container that keeps scrolling would be drawn from scroll
  tiles and not follow the scroll. Girard has no such page.
- gpui-fast also makes a Wayland protocol error quit the app.

## Results

Headless benches (`docs/performance.md`) and the new `perf_bench_gpu_*`
variants. These draw through the real wgpu renderer (Vulkan) and time each
frame's render to an image, which waits for the GPU and reads the pixels
back.

Method:
- `perf` profile, the same fixture, binaries run interleaved for six rounds.
- Load on the 32-core host was ~10 in rounds 2–3 and 60–80 in rounds 4–6.
- The table gives the median of rounds 2–3.
- The other rounds agree on direction everywhere except the GPU rows, which
  swing both ways.
- One run of A hung in `startup_cold` under the heavy load, and was killed.

| Scenario | Metric | master | A: gpui-kit 0.9 | B: gpui-fast | B vs A |
|---|---|---:|---:|---:|---:|
| busy_idle_frames | frame_ms | 1.89 | 1.62 | 0.84 | **−48%** |
| busy_idle_frames | workspace renders/frame | 2.41 | 2.41 | 1.26 | −48% |
| board | frame_ms | 0.47 | 0.40 | 0.17 | **−57%** |
| sidebar_many | tick_ms (all six rounds) | 0.79 | 0.64 | 0.46 | **−28%** |
| sidebar_many | workspace renders/tick | 2.29 | 2.30 | 1.10 | −52% |
| find_keystrokes | step_ms | 1.76 | 1.53 | 1.10 | −28% |
| transcript_scroll | frame_ms | 2.46 | 2.11 | 1.96 | −7% |
| streaming | frame_ms | 13.35 | 13.99 | 13.42 | −4% |
| streaming | workspace renders/frame | 4.38 | 4.38 | 3.29 | −25% |
| streaming | sidebar renders/frame | 0.25 | 0.25 | 2.17 | +769% |
| gpu_busy_idle_frames | gpu_ms | | 8.25 | 8.73 | +6% (noise) |
| gpu_streaming | gpu_ms | | 9.13 | 9.81 | +7% (noise) |
| gpu_transcript_scroll | gpu_ms | | 8.48 | 10.14 | +20% (noise, ±10% across rounds) |
| transcript_scroll | live MB after scrolling | 8.98 | 8.99 | 18.47 | **+9.5 MB** |
| session_switch | peak MB | 11.4 | 9.9 | 14.8 | +4.9 MB |
| startup_warm | open_window_ms | 37.6 | 38.2 | 45.2 | **+7 ms** |
| startup_cold | ready_ms | 78.3 | 80.7 | 85.5 | +5 ms |

The test binary grew from 795 MB to 830 MB (+4%), since gpui-pre still builds
underneath gpui-base.

### Reading them

- **Idle with agents working gets about twice as cheap.** That's when
  spinners turn and nothing else changes, Girard's most common state.
  Retained mode copies everything around the spinner instead of rebuilding
  it. Workspace renders halve.
- **Streaming and scrolling barely move.** Their cost is the transcript and
  the Markdown it lays out, which change every frame either way.
- **The sidebar renders more often.** gpui-fast rebuilds it whenever a
  session it reads changes. Girard's own summary gating used to hold it
  back. Each render costs ~0.05 ms, so this is cheap, but `SidebarView`
  writing to the workspace while it renders is worth untangling.
- **No GPU win shows up here.** Rendering to an image reads back the whole
  frame, and scroll tiles only pay off when presenting to a real surface. A
  live window could do better than these numbers; nothing measured here
  shows it.
- **Retained mode costs memory and start-up time.** Last frame's records
  stay alive: about 9.5 MB more after scrolling a long conversation, and 5
  to 8 MB more after switching sessions. The first window opens ~7 ms later.

## Risks

1. **The browser** is unverified in a live window (see gpui_web above).
2. **Render-time state that isn't tracked goes stale.** Retained mode only
   re-renders a view when something it read through GPUI changed. State
   read from clocks, statics, `Cell`s or mutexes doesn't count.
   - Covered: Home's spinners now have a ticker.
   - Still affected: relative times ("5m", "Updated 3 min ago") in
     non-cached views now update only when their view re-renders for
     another reason.
   - The sidebar and canvas tools were already cached views, so they behave
     as before.
3. **Maintenance.** gpui-fast is a Longbridge fork with its own releases.
   Zed fixes reach it only through them, and gpui_web's presenters now
   depend on two GPUIs' internals. Retention can be turned off for
   debugging with `GPUI_VIEW_RETENTION=0`, and scroll layers with
   `GPUI_SCROLL_LAYERS=0`.

## Recommendation

**Adopt gpui-fast, but don't merge until the live checks below pass.**

Against the bar set before measuring (≥10% faster on the streaming, scroll,
busy-idle and sidebar frames, with nothing worse by more than 10%), the
result is mixed:
- busy idle (−48%) and the sidebar (−28%) clear it;
- streaming (−4%) and scrolling (−7%) don't;
- startup is up to 19% slower;
- transcript memory roughly doubles.

The idle win matters most for how Girard feels, since agents spend most of
their time working with nothing else changing.

The gpui-kit 0.9 move (A) is worth keeping on its own: it costs nothing
measurable, and it is the prerequisite.

## Live checks before merging

Run with `GIRARD_PERF=1 RUST_LOG=info,girard::perf=info`, on master and on
this branch:

- **Idle CPU.** With two or three agents working and nothing streaming, run
  `pidstat -p $(pgrep -n girard) 1 30`. Compare CPU %, and `per_second`
  `workspace_renders` in the log.
- **Streaming.** During a long streamed reply, compare CPU % and how smooth
  scrolling feels.
- **Browser, on Wayland and X11.** Open a page and check that:
  - it shows;
  - it follows window and canvas resizes;
  - it hides on tab switch and comes back;
  - menus and popovers draw over it;
  - nothing stays covered after a dialog closes.
- **Browser on macOS and Windows:** the same checks.
- **Start-up time** (`startup … first_frame_presented`) and RSS after an hour.
