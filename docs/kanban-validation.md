# Kanban interaction and performance validation

The board uses a retained view and GPUI variable-height lists. Only visible and
nearby cards build element trees. Session lookup is indexed, and unchanged card
presentation does not invalidate the retained board. The stationary card and drag
preview share their renderer; the preview freezes its presentation, dimensions,
and focus appearance when dragging starts.

Ordering is stored in `board-order/<project-id>.json` beneath Wisp's data directory.
Version 1 contains five ordered ID arrays in `Stage::ALL` order. Ticket metadata
continues to determine stage membership. Reconciliation removes stale IDs and
appends missing tickets. Background workflow tasks never write presentation order.
Failed ordering writes preserve the previous manual order; successful workflow
transitions remain authoritative even if their ordering write fails.

Drag moves keep the board open through preparation and merge callbacks. Explicit
move/retry/resume buttons retain their chat navigation. Same-column reordering
does not execute a workflow, including for Merge and Done tickets. Pending
deletion blocks dragging; Delete and Retry deletion use the same card renderer
and confirmation flow as session deletion. Completed deletion removes saved
ordering and pending navigation state.

## Checks

```sh
cargo test --workspace --offline
cargo clippy -p zedpilot --offline --all-targets -- -D warnings
cargo fmt --all -- --check

# Linux headless rendering and native pointer/keyboard gestures; requires Vulkan.
cargo test -p zedpilot --release --offline kanban_ui_preview -- --ignored --nocapture

# 100 tickets, concentrated in To Do or distributed across the five stages.
WISP_KANBAN_BENCH=1 cargo test -p zedpilot --release --offline kanban_ui_preview -- --ignored --nocapture
WISP_KANBAN_BENCH=distributed cargo test -p zedpilot --release --offline kanban_ui_preview -- --ignored --nocapture
```

The headless fixture uses isolated application data. It checks both themes at
1540×820 and 760×600, native reordering, blocked and accepted workflow drops,
persistence failure, asynchronous placement, navigation intent, click and Enter
activation, cancellation, and horizontal/vertical edge scrolling. The 100-ticket
cases also assert that off-screen cards are absent from the rendered tree.

Screenshots and card crops are written to `target/kanban-ui-test/`. Preview checks
compare actual pixels for wrapped titles, metadata, status, errors, focus borders,
and enabled/disabled actions. Only the four transparent rounded-corner regions
are excluded, since their pixels contain the destination background. Dimensions
are checked independently. Toasts are cleared before visual comparisons so their
shadows cannot contaminate the source crop.

## Performance reference

Recorded on 2026-10-08, Linux x86-64, AMD Ryzen 9 7950X, release build, headless
GPUI/WGPU. Each sample measures pointer dispatch plus GPUI frame construction;
there are 120 samples per theme/window combination, repeated with synthetic
assistant-text updates and session notifications.

Before virtualization, the concentrated 100-ticket board measured 9.3–10.3 ms
p95. The new board measured approximately 1.4–1.6 ms p95 in the concentrated case
and 4.6–5.6 ms p95 when distributed across columns with many session rows in the
sidebar. After integrating the target branch’s deletion controls, the same checks
measured 1.6–1.9 ms and 5.5–6.5 ms p95 respectively. All stayed below the 16.7 ms
CPU frame budget in the reference runs.

These are headless CPU rendering measurements, not end-to-end desktop frame-rate
measurements. GPU presentation, screenshot readback, real provider traffic, and
operating-system compositor latency are outside the timed region. Avoid other
builds during benchmarking; timings are reported rather than enforced as a
hardware-dependent CI assertion.
