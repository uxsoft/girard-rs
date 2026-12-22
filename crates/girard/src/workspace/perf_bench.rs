//! Headless performance benches over a generated data directory: startup,
//! frames while a session works, streaming, scrolling, the sidebar, find
//! and switching sessions. Each prints `PERF scenario=… metric=…` lines;
//! `scripts/perf-compare.sh` runs them on two commits and compares.
//!
//! Layout and painting run on the CPU (no GPU renderer), so frame times are
//! the app's own work, not the compositor's. GPUI's test mode draws a dirty
//! window after every update rather than once per display frame, so a
//! frame's time is all the work of its 16 ms: timers, events, every draw.
//!
//! The `perf_bench_gpu_*` variants draw through the real wgpu renderer
//! (Vulkan, like the `*_preview` tests) and also time rendering each drawn
//! frame to an image (`gpu_ms`), which waits for the GPU. Their frame and
//! tick times leave that out, so they compare with the CPU benches.

use super::*;
use gpui_kit::{HeadlessAppContext, InputEvent as _};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicI64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use crate::perf::{self, Counter};

mod fixture;

// MARK: Allocation counting

/// Counts bytes allocated while [`COUNTING`]; other tests pay one load.
struct CountingAlloc;

static COUNTING: AtomicBool = AtomicBool::new(false);
static LIVE: AtomicI64 = AtomicI64::new(0);
static PEAK: AtomicI64 = AtomicI64::new(0);

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

fn track(delta: i64) {
    if COUNTING.load(Relaxed) {
        let live = LIVE.fetch_add(delta, Relaxed) + delta;
        PEAK.fetch_max(live, Relaxed);
    }
}

// SAFETY: forwards to the system allocator unchanged.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            track(layout.size() as i64);
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            track(layout.size() as i64);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        track(-(layout.size() as i64));
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new = unsafe { System.realloc(ptr, layout, new_size) };
        if !new.is_null() {
            track(new_size as i64 - layout.size() as i64);
        }
        new
    }
}

/// Starts counting allocations from zero.
fn count_allocations() {
    LIVE.store(0, Relaxed);
    PEAK.store(0, Relaxed);
    COUNTING.store(true, Relaxed);
}

/// Bytes allocated and not freed since [`count_allocations`].
fn live_mb() -> f64 {
    LIVE.load(Relaxed) as f64 / (1 << 20) as f64
}

fn peak_mb() -> f64 {
    PEAK.load(Relaxed) as f64 / (1 << 20) as f64
}

// MARK: Reporting

fn report(scenario: &str, metric: &str, unit: &str, mut samples: Vec<f64>) {
    assert!(!samples.is_empty(), "{scenario} {metric}: no samples");
    samples.sort_by(f64::total_cmp);
    let n = samples.len();
    let p95 = samples[((n as f64 * 0.95).ceil() as usize).clamp(1, n) - 1];
    eprintln!(
        "PERF scenario={scenario} metric={metric} unit={unit} median={:.3} p95={:.3} min={:.3} n={n}",
        samples[n / 2],
        p95,
        samples[0],
    );
}

fn report_one(scenario: &str, metric: &str, unit: &str, value: f64) {
    report(scenario, metric, unit, vec![value]);
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.
}

/// The total time of span `name` among `spans`.
fn span_ms(spans: &[(&'static str, perf::SpanStats)], name: &str) -> f64 {
    spans
        .iter()
        .find(|(n, _)| *n == name)
        .map_or(0., |(_, s)| ms(s.total))
}

// MARK: Harness

/// A generated data directory, kept for the scenario's windows.
struct Data {
    _dir: tempfile::TempDir,
    _data: store::TestDataDir,
    fixture: fixture::Fixture,
}

impl Data {
    fn new() -> Self {
        assert!(
            std::env::var_os("GIRARD_DEV_UPSTREAM").is_some(),
            "Run with GIRARD_DEV_UPSTREAM set (scripts/perf-compare.sh does), so no real \
             provider is checked"
        );
        let dir = tempfile::tempdir().unwrap();
        let data = store::TestDataDir::new(dir.path().join("data"));
        let fixture = fixture::generate(dir.path(), &fixture::Spec::from_env());
        perf::set_enabled(true);
        Self {
            _dir: dir,
            _data: data,
            fixture,
        }
    }
}

/// A headless window on the current data directory.
struct Bench {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    workspace: Entity<Workspace>,
    /// Each draw's render to an image, when drawn on the GPU.
    gpu: Option<Vec<f64>>,
    /// All the time spent rendering to images, which the frame and tick
    /// times leave out: it's the GPU's work and the readback's, reported
    /// as `gpu_ms`.
    gpu_spent: Duration,
}

impl Bench {
    fn open() -> (Self, Duration) {
        Self::open_on(false)
    }

    /// With `gpu`, on the real renderer rather than none.
    fn open_on(gpu: bool) -> (Self, Duration) {
        let mut cx = if gpu {
            HeadlessAppContext::with_platform(
                Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
                Arc::new(crate::assets::Assets),
                gpui_kit::platform::current_headless_renderer,
            )
        } else {
            HeadlessAppContext::with_platform(
                Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
                Arc::new(crate::assets::Assets),
                || Ok(None),
            )
        };
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::design::init(cx);
            // Measured as people see it.
            cx.set_reduce_motion(false);
        });
        let mut workspace = None;
        let start = Instant::now();
        let window = cx
            .open_window(size(px(1540.), px(900.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                workspace = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let opened = start.elapsed();
        (
            Self {
                cx,
                window: window.into(),
                workspace: workspace.unwrap(),
                gpu: gpu.then(Vec::new),
                gpu_spent: Duration::ZERO,
            },
            opened,
        )
    }

    fn with_window<R>(&mut self, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        self.cx
            .update_window(self.window, |_, window, cx| f(window, cx))
            .unwrap()
    }

    /// The draw's own time; on the GPU, the render to an image follows,
    /// untimed here.
    fn draw(&mut self) -> Duration {
        let drawn = self.with_window(|window, cx| {
            let start = Instant::now();
            window.draw(cx).clear(cx);
            start.elapsed()
        });
        if let Some(times) = &mut self.gpu {
            let rendered = Instant::now();
            self.cx.capture_screenshot(self.window).unwrap();
            let spent = rendered.elapsed();
            times.push(ms(spent));
            self.gpu_spent += spent;
        }
        drawn
    }

    /// The time since `start`, less what rendering to images took since
    /// `gpu_before` (an earlier [`Self::gpu_spent`]).
    fn since(&self, start: Instant, gpu_before: Duration) -> Duration {
        start.elapsed() - (self.gpu_spent - gpu_before)
    }

    /// The GPU render times since the last call, reported as `gpu_ms`.
    fn report_gpu(&mut self, scenario: &str) {
        if let Some(times) = self.gpu.as_mut().map(std::mem::take) {
            report(scenario, "gpu_ms", "ms", times);
        }
    }

    /// Forgets the GPU render times so far.
    fn reset_gpu(&mut self) {
        if let Some(times) = &mut self.gpu {
            times.clear();
        }
    }

    /// One display frame, timed: animation callbacks, 16 ms of timers and
    /// the work they wake, and a draw. `render_frame` would refresh every
    /// cached view, so the draw is called directly.
    fn frame(&mut self) -> Duration {
        let (start, gpu_before) = (Instant::now(), self.gpu_spent);
        self.with_window(|window, cx| {
            window.simulate_next_frame(cx);
        });
        self.cx.advance_clock(Duration::from_millis(16));
        self.cx.run_until_parked();
        self.draw();
        self.since(start, gpu_before)
    }

    fn settle(&mut self) {
        self.cx.run_until_parked();
        self.cx.advance_clock(Duration::from_millis(500));
        self.cx.run_until_parked();
        self.draw();
    }

    fn session(&mut self, id: &str) -> Entity<Session> {
        self.cx.update(|cx| {
            self.workspace
                .read(cx)
                .sessions
                .iter()
                .find(|s| s.read(cx).id() == id)
                .cloned()
                .unwrap_or_else(|| panic!("no session {id}"))
        })
    }

    fn activate(&mut self, session: Entity<Session>) {
        let workspace = self.workspace.clone();
        self.with_window(|window, cx| {
            workspace.update(cx, |w, cx| w.activate(session, window, cx));
        });
    }
}

/// Per-frame averages of the counters over `frames` frames.
fn report_counts(scenario: &str, counts: perf::Counts, frames: usize) {
    for (counter, metric) in [
        (Counter::WorkspaceRender, "draws_per_frame"),
        (Counter::WorkspaceNotify, "workspace_notifies_per_frame"),
        (Counter::SidebarRender, "sidebar_renders_per_frame"),
        (Counter::SessionRender, "session_renders_per_frame"),
        (Counter::CanvasRender, "canvas_renders_per_frame"),
        (Counter::SessionSummary, "summaries_per_frame"),
        (Counter::SessionChanged, "session_changed_per_frame"),
    ] {
        report_one(
            scenario,
            metric,
            "count",
            counts.get(counter) as f64 / frames as f64,
        );
    }
}

// MARK: Scenarios

fn startup(scenario: &str, warm: bool) {
    let data = Data::new();
    report_one(
        scenario,
        "fixture_mb",
        "MB",
        data.fixture.bytes_on_disk as f64 / (1 << 20) as f64,
    );
    report_one(scenario, "sessions", "count", data.fixture.sessions as f64);
    if warm {
        // A first start writes whatever later starts reuse.
        let (mut bench, _) = Bench::open();
        bench.settle();
        drop(bench);
        store::flush_session_saves();
    }
    let (mut open, mut restore, mut sessions_new, mut settled, mut live, mut rss) =
        Default::default();
    let mut tickets = Vec::new();
    let samples = |v: &mut Vec<f64>, x: f64| v.push(x);
    for _ in 0..5 {
        perf::take_spans();
        let rss_before = perf::rss_bytes().unwrap_or(0);
        count_allocations();
        let start = Instant::now();
        let (mut bench, opened) = Bench::open();
        bench.cx.run_until_parked();
        bench.draw();
        let ready = start.elapsed();
        store::flush_session_saves();
        let spans = perf::take_spans();
        samples(&mut open, ms(opened));
        samples(&mut restore, span_ms(&spans, "restore"));
        samples(&mut tickets, span_ms(&spans, "kanban_load"));
        samples(&mut sessions_new, span_ms(&spans, "sessions_new"));
        samples(&mut settled, ms(ready));
        samples(&mut live, live_mb());
        samples(
            &mut rss,
            perf::rss_bytes().unwrap_or(0).saturating_sub(rss_before) as f64 / (1 << 20) as f64,
        );
        drop(bench);
        COUNTING.store(false, Relaxed);
        if !warm {
            // Nothing a start wrote is reused by the next.
            let meta = store::data_dir().join("sessions").join("meta");
            std::fs::remove_dir_all(meta).ok();
        }
    }
    report(scenario, "open_window_ms", "ms", open);
    report(scenario, "restore_ms", "ms", restore);
    report(scenario, "kanban_load_ms", "ms", tickets);
    report(scenario, "sessions_new_ms", "ms", sessions_new);
    report(scenario, "ready_ms", "ms", settled);
    report(scenario, "live_mb_after_startup", "MB", live);
    report(scenario, "rss_delta_mb", "MB", rss);
}

#[::core::prelude::v1::test]
#[ignore = "perf bench; run via scripts/perf-compare.sh"]
fn perf_bench_startup_cold() {
    startup("startup_cold", false);
}

#[::core::prelude::v1::test]
#[ignore = "perf bench; run via scripts/perf-compare.sh"]
fn perf_bench_startup_warm() {
    startup("startup_warm", true);
}

/// A session works with nothing streaming: what its spinners cost.
#[::core::prelude::v1::test]
#[ignore = "perf bench; run via scripts/perf-compare.sh"]
fn perf_bench_busy_idle_frames() {
    busy_idle_frames("busy_idle_frames", false);
}

#[::core::prelude::v1::test]
#[ignore = "perf bench on Vulkan; run via scripts/perf-compare.sh"]
fn perf_bench_gpu_busy_idle_frames() {
    busy_idle_frames("gpu_busy_idle_frames", true);
}

fn busy_idle_frames(scenario: &str, gpu: bool) {
    let data = Data::new();
    let (mut bench, _) = Bench::open_on(gpu);
    bench.settle();
    let session = bench.session(&data.fixture.active);
    bench
        .cx
        .update(|cx| session.update(cx, |s, cx| s.bench_begin_turn(cx)));
    for _ in 0..10 {
        bench.frame();
    }
    perf::take_counts();
    bench.reset_gpu();
    let frames = 240;
    let times: Vec<f64> = (0..frames).map(|_| ms(bench.frame())).collect();
    let counts = perf::take_counts();
    report(scenario, "frame_ms", "ms", times);
    bench.report_gpu(scenario);
    report_counts(scenario, counts, frames);
}

/// The active session streams a reply: deltas, nested sub-agent deltas and
/// stderr each frame, and a finished message with a tool call every 40.
#[::core::prelude::v1::test]
#[ignore = "perf bench; run via scripts/perf-compare.sh"]
fn perf_bench_streaming() {
    streaming("streaming", false);
}

#[::core::prelude::v1::test]
#[ignore = "perf bench on Vulkan; run via scripts/perf-compare.sh"]
fn perf_bench_gpu_streaming() {
    streaming("gpu_streaming", true);
}

fn streaming(scenario: &str, gpu: bool) {
    use agent_core::{ContentBlock, Event, ToolResult};
    let data = Data::new();
    let (mut bench, _) = Bench::open_on(gpu);
    bench.settle();
    let session = bench.session(&data.fixture.active);
    let (tx, rx) = futures::channel::mpsc::unbounded();
    bench.cx.update(|cx| {
        session.update(cx, |s, cx| {
            s.bench_begin_turn(cx);
            s.bench_attach_events(rx, cx);
        })
    });
    let send = |event: Event| tx.unbounded_send(event).unwrap();
    send(Event::MessageStart {
        parent_tool_use_id: None,
    });
    for _ in 0..5 {
        bench.frame();
    }
    perf::take_counts();
    perf::take_spans();
    bench.reset_gpu();
    let frames = 300;
    let mut times = Vec::new();
    let mut events = 0usize;
    let mut text = String::new();
    for frame in 0..frames {
        for ix in 0..30 {
            let delta = format!(" word{ix} of the streamed reply");
            text.push_str(&delta);
            send(Event::TextDelta {
                parent_tool_use_id: None,
                text: delta,
            });
        }
        for _ in 0..10 {
            send(Event::TextDelta {
                parent_tool_use_id: Some("toolu_task".into()),
                text: " sub-agent text".into(),
            });
        }
        for _ in 0..5 {
            send(Event::Stderr("debug: something the harness logged".into()));
        }
        events += 45;
        if frame % 40 == 39 {
            let id = format!("toolu_bench_{frame}");
            send(Event::Assistant {
                message_id: Some(format!("msg_{frame}")),
                parent_tool_use_id: None,
                content: vec![
                    ContentBlock::Text(std::mem::take(&mut text)),
                    ContentBlock::ToolUse {
                        id: id.clone(),
                        name: "Bash".into(),
                        input: serde_json::json!({"command": "cargo test"}),
                    },
                ],
            });
            send(Event::ToolResults {
                parent_tool_use_id: None,
                results: vec![ToolResult {
                    tool_use_id: id,
                    content: "test result: ok. ".repeat(2000),
                    images: Vec::new(),
                    is_error: false,
                    patch: None,
                }],
            });
            send(Event::MessageStart {
                parent_tool_use_id: None,
            });
            events += 3;
        }
        times.push(ms(bench.frame()));
    }
    let counts = perf::take_counts();
    let handled = span_ms(&perf::take_spans(), "handle_events");
    let total: f64 = times.iter().sum();
    report(scenario, "frame_ms", "ms", times);
    bench.report_gpu(scenario);
    report_one(
        scenario,
        "ui_ms_per_100_events",
        "ms",
        total / events as f64 * 100.,
    );
    // Handling alone, without the draws test mode does after each update
    // (a real window draws once per frame).
    report_one(
        scenario,
        "handle_ms_per_100_events",
        "ms",
        handled / events as f64 * 100.,
    );
    report_counts(scenario, counts, frames);
}

/// Scrolling the largest conversation up and back down.
#[::core::prelude::v1::test]
#[ignore = "perf bench; run via scripts/perf-compare.sh"]
fn perf_bench_transcript_scroll() {
    transcript_scroll("transcript_scroll", false);
}

#[::core::prelude::v1::test]
#[ignore = "perf bench on Vulkan; run via scripts/perf-compare.sh"]
fn perf_bench_gpu_transcript_scroll() {
    transcript_scroll("gpu_transcript_scroll", true);
}

fn transcript_scroll(scenario: &str, gpu: bool) {
    let _data = Data::new();
    let (mut bench, _) = Bench::open_on(gpu);
    bench.settle();
    // Over the transcript, right of the sidebar.
    let position = point(px(900.), px(400.));
    bench.with_window(|window, cx| {
        window.dispatch_event(
            MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Default::default(),
            }
            .to_platform_input(),
            cx,
        );
    });
    count_allocations();
    bench.reset_gpu();
    let mut times = Vec::new();
    for step in 0..200 {
        let dy = if step < 100 { 240. } else { -240. };
        let (start, gpu_before) = (Instant::now(), bench.gpu_spent);
        bench.with_window(|window, cx| {
            window.dispatch_event(
                ScrollEvent {
                    position,
                    delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
        });
        bench.frame();
        times.push(ms(bench.since(start, gpu_before)));
    }
    report(scenario, "frame_ms", "ms", times);
    bench.report_gpu(scenario);
    report_one(scenario, "live_mb_delta", "MB", live_mb());
    COUNTING.store(false, Relaxed);
}

/// Three sessions work in the background while the sidebar lists them all.
#[::core::prelude::v1::test]
#[ignore = "perf bench; run via scripts/perf-compare.sh"]
fn perf_bench_sidebar_many() {
    sidebar_many("sidebar_many", false);
}

#[::core::prelude::v1::test]
#[ignore = "perf bench on Vulkan; run via scripts/perf-compare.sh"]
fn perf_bench_gpu_sidebar_many() {
    sidebar_many("gpu_sidebar_many", true);
}

fn sidebar_many(scenario: &str, gpu: bool) {
    let data = Data::new();
    let (mut bench, _) = Bench::open_on(gpu);
    bench.settle();
    for id in data.fixture.others.iter().take(3) {
        let session = bench.session(id);
        bench
            .cx
            .update(|cx| session.update(cx, |s, cx| s.bench_begin_turn(cx)));
    }
    bench.settle();
    perf::take_counts();
    perf::take_spans();
    bench.reset_gpu();
    let ticks = 120;
    let mut times = Vec::new();
    for _ in 0..ticks {
        bench.cx.advance_clock(design::SPINNER_STEP);
        bench.cx.run_until_parked();
        times.push(ms(bench.draw()));
    }
    let counts = perf::take_counts();
    let spans = perf::take_spans();
    let sidebar = spans
        .iter()
        .find(|(n, _)| *n == "render_sidebar")
        .map(|(_, s)| s.total.as_secs_f64() * 1000. / s.count.max(1) as f64)
        .unwrap_or(0.);
    report(scenario, "tick_ms", "ms", times);
    bench.report_gpu(scenario);
    report_one(scenario, "sidebar_render_ms", "ms", sidebar);
    report_one(
        scenario,
        "sidebar_renders_per_tick",
        "count",
        counts.get(Counter::SidebarRender) as f64 / ticks as f64,
    );
    report_one(
        scenario,
        "workspace_renders_per_tick",
        "count",
        counts.get(Counter::WorkspaceRender) as f64 / ticks as f64,
    );
}

/// Typing a query into find in conversation, one character at a time.
#[::core::prelude::v1::test]
#[ignore = "perf bench; run via scripts/perf-compare.sh"]
fn perf_bench_find_keystrokes() {
    let scenario = "find_keystrokes";
    let data = Data::new();
    let (mut bench, _) = Bench::open();
    bench.settle();
    let workspace = bench.workspace.clone();
    bench.with_window(|window, cx| {
        workspace.update(cx, |w, cx| w.open_chat_search(window, cx));
    });
    bench.settle();
    let input = bench.cx.update(|cx| {
        workspace
            .read(cx)
            .chat_search
            .as_ref()
            .unwrap()
            .input
            .clone()
    });
    let query = "fn main(";
    let mut steps = Vec::new();
    let start_all = Instant::now();
    for end in 1..=query.len() {
        let typed = &query[..end];
        let start = Instant::now();
        bench.with_window(|window, cx| {
            input.update(cx, |input, cx| {
                input.set_value(typed, window, cx);
                cx.emit(gpui_kit::component::input::InputEvent::Change);
            });
        });
        bench.cx.run_until_parked();
        bench.draw();
        steps.push(ms(start.elapsed()));
        // Faster than anyone types.
        bench.cx.advance_clock(Duration::from_millis(60));
    }
    bench.cx.advance_clock(Duration::from_millis(300));
    bench.cx.run_until_parked();
    bench.draw();
    let total = ms(start_all.elapsed());
    let session = bench.session(&data.fixture.active);
    let found = bench
        .cx
        .update(|cx| session.read(cx).search_status())
        .map_or(0, |(_, n)| n);
    assert!(found > 0, "the query occurs in every reply");
    report(scenario, "step_ms", "ms", steps);
    report_one(scenario, "total_ms", "ms", total);
    report_one(scenario, "matches", "count", found as f64);
}

/// Opening ten conversations not shown yet, then leaving them idle.
#[::core::prelude::v1::test]
#[ignore = "perf bench; run via scripts/perf-compare.sh"]
fn perf_bench_session_switch() {
    let scenario = "session_switch";
    let data = Data::new();
    let (mut bench, _) = Bench::open();
    bench.settle();
    count_allocations();
    let mut times = Vec::new();
    for id in &data.fixture.others {
        let session = bench.session(id);
        let start = Instant::now();
        bench.activate(session);
        bench.cx.run_until_parked();
        bench.draw();
        times.push(ms(start.elapsed()));
    }
    report(scenario, "switch_ms", "ms", times);
    report_one(scenario, "live_mb_delta_after_switches", "MB", live_mb());
    report_one(scenario, "peak_mb", "MB", peak_mb());
    // Long enough for idle conversations to be let go.
    for _ in 0..12 {
        bench.cx.advance_clock(Duration::from_secs(60));
        bench.cx.run_until_parked();
    }
    store::flush_session_saves();
    bench.draw();
    report_one(scenario, "live_mb_delta_after_idle", "MB", live_mb());
    COUNTING.store(false, Relaxed);
}

/// Saving the largest conversation, as each turn does several times.
#[::core::prelude::v1::test]
#[ignore = "perf bench; run via scripts/perf-compare.sh"]
fn perf_bench_save_cost() {
    let scenario = "save_cost";
    let data = Data::new();
    let (mut bench, _) = Bench::open();
    bench.settle();
    let session = bench.session(&data.fixture.active);
    let mut ui = Vec::new();
    let mut written = Vec::new();
    for _ in 0..20 {
        let start = Instant::now();
        bench.cx.update(|cx| session.read(cx).save());
        ui.push(ms(start.elapsed()));
        let start = Instant::now();
        store::flush_session_saves();
        written.push(ms(start.elapsed()));
    }
    report(scenario, "save_ui_ms", "ms", ui);
    report(scenario, "write_ms", "ms", written);
    let size = std::fs::metadata(
        store::data_dir()
            .join("sessions")
            .join(format!("{}.json", data.fixture.active)),
    )
    .map_or(0, |m| m.len());
    report_one(scenario, "file_mb", "MB", size as f64 / (1 << 20) as f64);
}

/// The Kanban board of a project whose ticket conversations aren't open.
#[::core::prelude::v1::test]
#[ignore = "perf bench; run via scripts/perf-compare.sh"]
fn perf_bench_board() {
    let scenario = "board";
    let _data = Data::new();
    let (mut bench, _) = Bench::open();
    bench.settle();
    let workspace = bench.workspace.clone();
    bench.cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            w.settings.ui.active_board = Some(w.projects[0].id.clone());
            w.active = None;
            cx.notify();
        })
    });
    bench.settle();
    perf::take_counts();
    let mut times = Vec::new();
    for _ in 0..60 {
        bench
            .cx
            .update(|cx| workspace.update(cx, |_, cx| cx.notify()));
        times.push(ms(bench.frame()));
    }
    let counts = perf::take_counts();
    report(scenario, "frame_ms", "ms", times);
    report_one(
        scenario,
        "board_renders_per_frame",
        "count",
        counts.get(Counter::BoardRender) as f64 / 60.,
    );
}
