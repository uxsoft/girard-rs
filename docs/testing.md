# Testing

How to run Girard's tests, what keeps a new ticket worktree from building
everything again, and what the November 2026 cleanup changed, measured
before and after.

## Running the tests

```sh
mise run check                                # clippy, every target
mise run test                                 # every crate's tests, with cargo-nextest
cargo nextest run -p girard kanban            # one crate, tests whose names contain "kanban"
cargo nextest run -p model_gateway --no-capture  # see a test's output as it runs
```

`mise run test` runs `cargo nextest run --workspace --tests`:

- **One process per test, all binaries at once.** `cargo test` runs the crates' test binaries one after another.
- **The slowest tests last in its report.** `.config/nextest.toml` calls a test slow after 15 s and stops it after 2 minutes.
- **`--tests` builds no examples.** `mise run check` still compiles them.

The library crates have no doctests and say so (`doctest = false`), so `cargo test` skips ten empty rustdoc passes.

Tests that need things a plain machine lacks are `#[ignore]`d. They run by name with `cargo test`, not nextest, because many need one thread:

| Suite | What it needs | How it runs |
|---|---|---|
| `*_preview` | Vulkan (lavapipe will do) | `cargo test -p girard <name>_preview -- --ignored`; screenshots go to `target/*-test/` (README, Development) |
| `perf_bench_*` | | `mise run perf <base-ref>` ([performance.md](performance.md)) |
| `harness_live_*` | The real CLIs and your subscriptions | `cargo test -p girard --release harness_live -- --ignored --test-threads=1`, or `mise run harness-sim` ([harness-integration.md](harness-integration.md)) |
| The others | Podman, the keychain, a display or the network | By hand; each says what it needs |

The remote protocol's JSON schema and test vectors (`crates/remote_protocol/schema/`, `testdata/`) are generated from the code and checked by its `golden` tests, which also fail while they are stale. The iOS app's tests replay the same files. After changing the protocol, run `cargo run -p remote_protocol --bin gen_vectors` and commit what changed ([remote-control.md](remote-control.md)).

Run tests from an agent session as `env -u GIRARD_SESSION_ID …`. Otherwise the processes they start are tagged with the session's id.

### Keeping tests fast

The whole default suite runs in about 2 s. Keep it that way:

- **Use the fake clock.** A test waits with `cx.advance_clock`, or with a short wait under `cfg(test)`, never real seconds. Examples are `hooks::PROCESS_EXIT_WAIT` and the Copilot `mcp_log` poll.
- **Keep Workspace tests offline.** A test that builds a whole `Workspace` holds an `OfflineWorkspaces` guard: no gateway, provider CLIs, keychain or price download.
- **Share setup within a test.** A test needing a git repository gets one from `Repo::new()` or `local_repo()` in `kanban/tests.rs`, and checks the steps of one scenario in it rather than setting up a repository per assertion.

## Builds in a new worktree

Each ticket worktree starts without `target/`. Two things that `scripts/dev-env.sh` sets up, through mise, keep its first build from starting from nothing:

- **sccache** (`RUSTC_WRAPPER=sccache`) caches compiled dependencies, Rust and C/C++, in `~/.cache/sccache` (30 GB at most). `sccache --show-stats` shows the hits.
  - Workspace crates build incrementally and aren't cached.
  - A build with `CARGO_TARGET_DIR` set misses the cache whenever another build's value differed, because sccache hashes the `CARGO_*` variables.
- **One CEF download** (`CEF_PATH=~/.cache/girard/cef`) on Linux. Without it, every target directory downloads Chromium (326 MB) and unpacks it (1.5 GB) twice: once for clippy and once for the tests.
  - `scripts/cef-dir.sh` finds whichever distribution the build used.
  - macOS bundles take `CEF_PATH` as the distribution itself, so it stays unset there.

The workflows set `CI`, which turns both off. They install only Rust and keep their own cache.

## Before and after

Measured on 8 November 2026 on the Linux dev container: 32 threads, 30 GB of memory, Rust 1.99.1, with the crates.io registry already downloaded. "Before" is commit 1213b55, with no caches.

"After" is this branch, first in a worktree on empty caches (the first one on a machine), then in a second worktree on the caches the first one filled. Each column is a new worktree's first `mise run check` and `mise run test`, then the same pair again after an edit to `girard`.

| Seconds | Before | After, empty caches | After, warm caches |
|---|---:|---:|---:|
| Clippy, cold | 105 | 93 | 53 |
| Test build, cold | 311 | 182 | 157 |
| Test run | 23.4 | 4.5 | 4.2 |
| **New worktree, total** | **439** | **280** | **214** |
| Clippy after an edit | 9.1 | 7.0 | 4.0 |
| Test build and run after an edit | 10.6 | 9.4 | 10.3 |
| Size of `target/` | 25 GB | 18 GB | 18 GB |

What made the difference:

- **The test run fell from 23.4 s to about 4 s.**
  - 19 s of it were ten empty doctest passes, which `doctest = false` drops.
  - nextest runs the 911 tests in about 2 s, against 4 s for `cargo test`. It no longer waits for one binary to finish before starting the next.
  - The slowest test went from 2.5 s to 0.9 s:
    - The two leftover-process tests wait 0.4 s under test, not 2 s.
    - The two default Workspace tests no longer start the gateway and the provider CLIs, so they take 0.28 s and 0.14 s instead of 0.84 s and 0.71 s.
    - The expected timeouts in the Codex and Copilot harness tests are shorter.
- **The cold test build fell from 311 s to 182 s with no cache at all.**
  - CEF is downloaded and unpacked once, not again for the test build (3 minutes of the old build).
  - The ten examples aren't built.
- **On warm caches, the test build falls to 157 s and clippy to 53 s.**
  - sccache serves 69% of the Rust compilations and 87% of the C/C++ ones, such as aws-lc-sys and SQLite.
  - The rest are binaries, proc macros and the workspace's own crates, which sccache can't cache. Crates that embed their build directory's path miss too, and so do the crates built on top of them.
  - The workspace's own crates are `girard`'s 41 s test binary, `merman`, `gpui` and the AWS SDK.

The tests dropped from 930 to 911, by merging and deleting, not by skipping:

| Where | What happened |
|---|---|
| `kanban/tests.rs` | The deletion, local-merge and trash tests became scenarios that share one repository each. The "loads from older files" tests became one table-driven test. Two tests that needed only a data folder no longer create a git repository. |
| `store/tests.rs`, `canvas.rs`, `shell_env.rs` | The same: one test per shape of check. |
| Three other tests | Deleted: `gateway_sessions_leave_out_web_search` and `runs_the_dev_task_on_its_port` checked only constants, and the gateway's `translates_chat_stream_to_messages` is covered by `every_answer_reaches_every_client_intact`. |

The 100 ignored tests are unchanged.

What remains, if builds should get faster still:

- **A shared Cargo `build-dir`** would let worktrees reuse each other's dependencies without compiling them at all. Cargo locks it, so agents building at the same time would wait for each other.
- **Fewer heavy dependencies.** `merman` (Mermaid) and the AWS SDK take about 100 s of CPU each.
