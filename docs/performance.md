# Performance

How Girard's startup, rendering and memory are measured, what changed in the
October 2026 pass, and what the numbers were before and after. The move to
gpui-fast, a retained-mode GPUI, is measured in
[gpui-fast-evaluation.md](history/gpui-fast-evaluation.md).

## Measuring

### In the app: `GIRARD_PERF=1`

```sh
GIRARD_PERF=1 RUST_LOG=info,girard::perf=info mise run run
```

With `GIRARD_PERF` set, Girard logs under the `girard::perf` target. Without it,
each instrumentation point costs one relaxed atomic load.

- **`startup …`**, once the first frame is on screen. Times are milliseconds
  since `main` started; `pre_main` is the time before `main` (Linux, from
  `/proc`; it includes loading Chromium's library).

  ```
  startup pre_main=<ms> tracing_ready=<ms> login_env=<ms> run_cb=<ms> gpui_init=<ms>
    window_open=<ms> restore_done=<ms> (sessions=<n> bytes=<n> full_parses=<n> meta_hits=<n> tickets=<n>)
    sessions_new=<ms> workspace_new=<ms> first_render=<ms> first_frame_begin=<ms>
    first_frame_presented=<ms> rss=<MB>
  ```

  `login_env` jumps by up to 5 s when Girard is started outside a terminal
  with no cached login environment (see the README's Configuration).
  `restore_done` shows how many sessions were known from their meta files
  rather than parsed.
- **`per_second …`**, every second something happened: how many times views
  rendered (`workspace_renders`, `sidebar_renders`, `session_renders`,
  `canvas_renders`, `board_renders`), how often the workspace was notified
  (`workspace_notifies`), session summaries computed and transcript syncs
  (`summaries`, `session_changed`), harness events and the batches they were
  handled in, transcripts loaded and let go, saves, and resident memory.
  While a session works, `workspace_notifies` should stay near zero and
  `session_renders` near 12 a second (the spinner's step).
- **`spans …`**, every second: count, total and longest time of the timed
  paths (`restore`, `load_sessions`, `kanban_load`, `sessions_new`,
  `handle_events`, `render_sidebar`, `render_board`, `run_chat_search`,
  `transcript_load`, `session_save_clone`). At debug level, any span over
  8 ms is logged as it ends.

The code is in `crates/girard/src/perf.rs`.

### Benches: `mise run perf <base-ref> [head-ref]`

`scripts/perf-compare.sh` runs the headless benches on two commits and writes
`target/perf/compare.md`. With no head ref it benches the working tree. Each
commit builds in a temporary git worktree under `target/`, sharing the build
cache. The benches are `#[ignore]`d tests named `perf_bench_*`
(`crates/girard/src/workspace/perf_bench.rs`, and `perf_bench_token_tally` in
`crates/providers/src/api_cost.rs`). They print `PERF scenario=… metric=…
median=… p95=…` lines, which the script collects.

To run one bench by hand:

```sh
GIRARD_DEV_UPSTREAM=http://127.0.0.1:9 cargo test -p girard --profile perf perf_bench_streaming -- --ignored --nocapture --test-threads=1
```

`GIRARD_DEV_UPSTREAM` keeps the provider hub to Girard's offline dev provider, so
no real sign-in is checked. `--test-threads=1` is needed: the test data
directory is per thread. `GIRARD_PERF_SCALE` scales the generated data
(default 1).

The benches open the real `Workspace` in a headless window over a generated
data directory. The fixture is deterministic:

- 2 projects, 62 sessions, 36 MB of transcripts:
  - 30 small sessions (about 40 items each);
  - 24 medium ones (about 300 items);
  - 6 large ones (about 1,500 items and 4 MB each, with occasional tool
    outputs of 50 to 160 KB).
- 40 tickets across every stage.
- The active session is a large one.

| Scenario | What it does |
|---|---|
| `startup_cold`, `startup_warm` | Opens the workspace five times, without and with meta files from an earlier start. Measures `Workspace::new` and the first draw (`open_window_ms`), restoring the stores (`restore_ms`), creating the sessions, the time until everything started has settled (`ready_ms`), and the memory still allocated afterwards. |
| `busy_idle_frames` | The active session works with nothing streaming, for 240 frames: what its spinners cost. |
| `streaming` | The active session streams: 30 text deltas, 10 sub-agent deltas and 5 stderr lines per frame, and a finished message with a tool call and a 34 KB result every 40 frames, for 300 frames. |
| `transcript_scroll` | 200 wheel scrolls up and down the largest conversation. |
| `sidebar_many` | Three sessions work in the background; 120 sidebar spinner ticks. |
| `find_keystrokes` | Types `fn main(` into find in conversation, a key every 60 ms. |
| `session_switch` | Opens ten conversations not shown yet, then leaves them idle for 12 minutes. |
| `save_cost` | Saves the largest conversation 20 times. |
| `board` | The Kanban board of a project whose ticket conversations aren't loaded. |
| `token_tally` | Counts a 12,000-line Claude Code transcript, then counts it again after 10 more lines. |

#### Caveats

- **No GPU.** Layout and painting run on the CPU without a renderer, so
  frame times are Girard's own work, not rasterizing or compositing. The
  `perf_bench_gpu_*` variants of `busy_idle_frames`, `streaming`,
  `transcript_scroll` and `sidebar_many` draw through the real wgpu
  renderer instead (Vulkan, as the `*_preview` tests do). Each draw also
  renders the frame to an image, timed as `gpu_ms` and left out of their
  `frame_ms` and `tick_ms`. That waits for the GPU and reads the pixels
  back, so it costs more than a real window's present.
- **Extra draws in GPUI's test mode.** The test mode draws a dirty window
  after every update, not once per display frame. A frame's time is all the
  work in its 16 ms: timers, events and every draw. The streaming numbers
  before the change include about 48 draws per frame that a real window
  would coalesce into one. `handle_ms_per_100_events` excludes draws. It
  shows the per-event work alone, which a real window does pay.
- **Background work on the test thread.** GPUI's test executor runs
  background tasks, such as Markdown parsing, on the test's thread. The
  app runs them on other cores, so they count toward these frame times but
  not toward the app's UI thread.
- **Memory deltas.** The `live_mb` metrics count allocations made and not
  freed since the scenario started measuring. A negative value means more
  was freed than allocated.

## What changed

1. **Animations no longer redraw the window around them.** A GPUI animation
   notifies the view it is in every frame. The send button's busy ring sat
   in the workspace view, so while an agent worked:
   - the workspace was notified about 60 times a second;
   - every revision-keyed cache was invalidated;
   - the sidebar rebuilt.

   The ring is now a cached view of its own. The transcript's three spinners
   turn with the session's clock (every 80 ms while shown, as the sidebar's
   always did). Canvas tools (Markdown, diff, files, terminal) are cached
   views. The browser isn't, since its page follows the bounds it reports
   while painting.
2. **Transcripts share their items and answer from a digest** (`transcript.rs`).
   - Items are `Arc`-shared, so a save copies pointers instead of the
     conversation.
   - Pending decisions, plan and merge readiness, the task list, the latest
     request and turn footers come from one cached pass over the items. The
     status checks used to run several full scans on every event.
3. **Harness events are handled in batches.** Events waiting together go
   through one update and one transcript sync. Sub-agent deltas, stderr and
   other status messages trigger none.
4. **Conversations load when they are used.**
   - Each session file has a meta file (`sessions/meta/<id>.json`) with its
     fields and digest, valid while the session file's size, time and inode
     match.
   - Startup parses only the active conversation; the rest are known from
     their meta files. A conversation is read back when it is opened (in
     the background above 1 MB), searched, sent a message or reviewed. A
     change to one not loaded reads it back first.
   - Conversations not shown for 10 minutes, with nothing running or
     waiting, are let go. Switching away frees a conversation's text views
     and decoded pictures at once.
   - Sessions are saved as compact JSON. A session not loaded saves only its
     fields and keeps its stored items byte for byte. One that can't be read
     back is never written.
5. **Render paths stopped redoing work.**
   - Model lists are cached per harness.
   - The diff's gutter width is measured once per diff.
   - MCP tool summaries serialize only the start of their input.
   - A reply row prepares its Markdown once per draw.
   - Decoded `data:` images are kept.
6. **Find in conversation** waits for typing to pause (150 ms). Replies are
   checked on their Markdown source before a text view is built to search
   their rendered text. A test checks that this check never misses rendered
   text.
7. **Startup and token counting.**
   - The 3 MB price list is read and parsed off the async runtime's two
     workers.
   - The window icon is decoded only on X11.
   - Token counts read only what a conversation's Claude Code or Codex logs
     gained since the last count.
8. **Release builds** use thin LTO and one codegen unit.

Not changed:
- **The login-shell probe.** It blocks only without a cache, and changing
  the environment once threads exist isn't sound.
- **Ticket loading.** It takes 0.4 ms for 40 tickets.
- **Session lookup by id and per-row sidebar views.** The sidebar renders in
  0.23 ms with 62 sessions.

## Results

Run on an AMD Ryzen 9 7950X (16 cores), Linux 7.3, with the `perf` profile
(release without LTO). `3c8cca2` (instrumentation only) is compared with
`2a75045` (all changes). Medians; **bold** changes are 5% or more.

| Scenario | Metric | Unit | Before | After | Change |
|---|---|---|---:|---:|---:|
| busy_idle_frames | frame_ms | ms | 4.69 | 1.93 | **-59%** |
| busy_idle_frames | draws_per_frame | count | 2.23 | 2.41 | **+8%** |
| busy_idle_frames | workspace_notifies_per_frame | count | 1.00 | 0.00 | **-100%** |
| busy_idle_frames | sidebar_renders_per_frame | count | 1.20 | 0.20 | **-83%** |
| busy_idle_frames | session_renders_per_frame | count | 1.03 | 0.22 | **-79%** |
| busy_idle_frames | canvas_renders_per_frame | count | 0.00 | 0.00 | 0% |
| busy_idle_frames | summaries_per_frame | count | 1.03 | 0.22 | **-79%** |
| busy_idle_frames | session_changed_per_frame | count | 0.00 | 0.00 | 0% |
| find_keystrokes | step_ms | ms | 43.9 | 2.15 | **-95%** |
| find_keystrokes | total_ms | ms | 1925 | 118 | **-94%** |
| find_keystrokes | matches | count | 124 | 124 | 0% |
| save_cost | save_ui_ms | ms | 1.53 | 0.01 | **-99%** |
| save_cost | write_ms | ms | 2.76 | 2.92 | **+6%** |
| save_cost | file_mb | MB | 3.97 | 3.84 | -3% |
| session_switch | switch_ms | ms | 7.43 | 9.12 | **+23%** |
| session_switch | live_mb_delta_after_switches | MB | 3.65 | 9.36 | **+156%** |
| session_switch | peak_mb | MB | 4.86 | 10.7 | **+121%** |
| session_switch | live_mb_delta_after_idle | MB | 3.62 | -9.32 | **-357%** |
| sidebar_many | tick_ms | ms | 0.99 | 0.97 | -1% |
| sidebar_many | sidebar_render_ms | ms | 0.28 | 0.23 | **-16%** |
| sidebar_many | sidebar_renders_per_tick | count | 1.00 | 1.00 | 0% |
| sidebar_many | workspace_renders_per_tick | count | 2.31 | 2.30 | -0% |
| startup_cold | fixture_mb | MB | 35.7 | 35.7 | 0% |
| startup_cold | sessions | count | 62.0 | 62.0 | 0% |
| startup_cold | open_window_ms | ms | 97.1 | 97.1 | +0% |
| startup_cold | restore_ms | ms | 10.4 | 12.2 | **+18%** |
| startup_cold | sessions_new_ms | ms | 2.39 | 0.39 | **-84%** |
| startup_cold | ready_ms | ms | 136 | 135 | -1% |
| startup_cold | live_mb_after_startup | MB | 89.7 | 51.0 | **-43%** |
| startup_cold | rss_delta_mb | MB | 226 | 188 | **-17%** |
| startup_warm | fixture_mb | MB | 35.7 | 35.7 | 0% |
| startup_warm | sessions | count | 62.0 | 62.0 | 0% |
| startup_warm | open_window_ms | ms | 95.9 | 86.8 | **-10%** |
| startup_warm | restore_ms | ms | 10.6 | 3.75 | **-64%** |
| startup_warm | sessions_new_ms | ms | 2.30 | 0.31 | **-86%** |
| startup_warm | ready_ms | ms | 135 | 124 | **-8%** |
| startup_warm | live_mb_after_startup | MB | 89.7 | 51.0 | **-43%** |
| startup_warm | rss_delta_mb | MB | 204 | 187 | **-8%** |
| streaming | frame_ms | ms | 105 | 12.4 | **-88%** |
| streaming | ui_ms_per_100_events | ms | 252 | 29.1 | **-88%** |
| streaming | handle_ms_per_100_events | ms | 0.50 | 0.03 | **-93%** |
| streaming | draws_per_frame | count | 48.3 | 4.38 | **-91%** |
| streaming | workspace_notifies_per_frame | count | 1.05 | 0.05 | **-95%** |
| streaming | sidebar_renders_per_frame | count | 1.25 | 0.25 | **-80%** |
| streaming | session_renders_per_frame | count | 47.1 | 2.19 | **-95%** |
| streaming | canvas_renders_per_frame | count | 0.00 | 0.00 | 0% |
| streaming | summaries_per_frame | count | 46.1 | 1.22 | **-97%** |
| streaming | session_changed_per_frame | count | 45.1 | 1.05 | **-98%** |
| transcript_scroll | frame_ms | ms | 2.68 | 2.65 | -1% |
| transcript_scroll | live_mb_delta | MB | 7.75 | 7.75 | +0% |
| token_tally | first_scan | ms | 14.7 | 16.7 | **+14%** |
| token_tally | rescan | ms | 14.6 | 0.35 | **-98%** |
| board | frame_ms | ms | – | 0.54 | – |
| board | board_renders_per_frame | count | – | 0.02 | – |
| startup_cold | kanban_load_ms | ms | – | 0.33 | – |
| startup_warm | kanban_load_ms | ms | – | 0.36 | – |

### Reading the results

- **While a session works,** the workspace is no longer notified each frame.
  The sidebar and transcript redraw about 5 times less often, and an idle
  busy frame costs 59% less.
- **Streaming** does about 45 times less work per frame: one transcript sync
  and one summary instead of one per event. The 88% drop in frame time is
  partly the test mode's extra draws (see the caveats).
  `handle_ms_per_100_events` (-93%) is the part a real window saves as well.
- **Startup.** Live memory after startup drops 43% (90 to 51 MB). That is
  what it took to keep every transcript parsed, and it grows with history.
  - Warm starts restore 64% faster.
  - A cold start, the first with this version, is 18% slower to restore:
    it parses every transcript once and writes the meta files.
  - Most of `open_window_ms` and `ready_ms` (about 85 ms) is outside the
    restore and session creation the benches time separately. This pass
    didn't profile it; the `startup` log line splits it in the real app.
- **Opening a conversation not shown yet** takes 23% longer (7.4 to 9.1 ms),
  since it is read from disk now. Its memory shows up when it is opened
  (`live_mb_delta_after_switches`). After 10 idle minutes it is given back
  (`live_mb_delta_after_idle`: -9.3 MB, where the old version kept
  everything).
- **Find** is 95% faster per keystroke and 94% faster for the whole query,
  with the same 124 matches.
- **Saves** no longer copy the conversation on the UI thread (1.5 ms to
  0.01 ms for a 4 MB transcript).
- **Counting tokens** again after a turn reads only the new lines (-98%). A
  first count is 14% slower, because it keeps what it read.
- **Unchanged:** scrolling a long conversation and the sidebar tick. They
  were already cheap.

### Release profile (thin LTO, one codegen unit)

The same benches at `2a75045`, built with the `perf` profile (no LTO, 16
codegen units) and with the new `release` profile. Timings only.

| Scenario | Metric | Unit | Before | After | Change |
|---|---|---|---:|---:|---:|
| board | frame_ms | ms | 0.54 | 0.55 | +3% |
| busy_idle_frames | frame_ms | ms | 1.93 | 1.91 | -1% |
| find_keystrokes | step_ms | ms | 2.15 | 2.10 | -2% |
| find_keystrokes | total_ms | ms | 118 | 105 | **-11%** |
| save_cost | save_ui_ms | ms | 0.01 | 0.01 | 0% |
| save_cost | write_ms | ms | 2.92 | 2.98 | +2% |
| session_switch | switch_ms | ms | 9.12 | 8.69 | -5% |
| sidebar_many | tick_ms | ms | 0.97 | 0.95 | -2% |
| sidebar_many | sidebar_render_ms | ms | 0.23 | 0.22 | **-6%** |
| startup_cold | open_window_ms | ms | 97.1 | 87.8 | **-10%** |
| startup_cold | restore_ms | ms | 12.2 | 14.3 | **+17%** |
| startup_cold | kanban_load_ms | ms | 0.33 | 0.35 | **+6%** |
| startup_cold | sessions_new_ms | ms | 0.39 | 0.35 | **-10%** |
| startup_cold | ready_ms | ms | 135 | 124 | **-8%** |
| startup_warm | open_window_ms | ms | 86.8 | 77.3 | **-11%** |
| startup_warm | restore_ms | ms | 3.75 | 3.64 | -3% |
| startup_warm | kanban_load_ms | ms | 0.36 | 0.36 | +0% |
| startup_warm | sessions_new_ms | ms | 0.31 | 0.23 | **-25%** |
| startup_warm | ready_ms | ms | 124 | 114 | **-8%** |
| streaming | frame_ms | ms | 12.4 | 11.7 | **-6%** |
| streaming | ui_ms_per_100_events | ms | 29.1 | 27.7 | -5% |
| streaming | handle_ms_per_100_events | ms | 0.03 | 0.03 | **-6%** |
| transcript_scroll | frame_ms | ms | 2.65 | 2.56 | -3% |
| token_tally | first_scan | ms | 16.7 | 15.9 | **-5%** |
| token_tally | rescan | ms | 0.35 | 0.33 | -5% |

Opening the window and becoming ready are about 10% faster. The other
changes are mostly within run to run noise. The cold restore (+17%) is
dominated by file reads and JSON parsing spread over threads, which vary
from run to run. Release builds take longer to link.

## Checking a change

Run `mise run perf <commit before>` on the branch and read
`target/perf/compare.md`. Frame-time changes under about 10% are within run
to run noise on a busy machine. The count metrics (`*_per_frame`, `matches`)
are exact.
