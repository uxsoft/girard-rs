# Testing

How to run Girard's tests, and what keeps a new ticket worktree from building
everything again.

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

## Faster builds still

- **A shared Cargo `build-dir`** would let worktrees reuse each other's dependencies without compiling them at all. Cargo locks it, so agents building at the same time would wait for each other.
- **Fewer heavy dependencies.** `merman` (Mermaid) and the AWS SDK take about 100 s of CPU each.
