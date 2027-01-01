# Architecture and development

How Girard is built, tested, packaged and released. For using it, see the [user guide](user-guide.md).

## Architecture

```mermaid
flowchart LR
  UI[GPUI app<br/>sidebar · transcript · composer · settings] --> H[Harness trait<br/>Claude Code · Codex · Copilot CLI]
  UI --> PR[Provider trait<br/>Claude · ChatGPT · Copilot · Grok · OpenAI-compatible]
  H -->|native auth| Vendor[Anthropic / OpenAI / Copilot]
  H -->|Messages · Responses · Chat| GW[Local gateway<br/>127.0.0.1:random]
  PR -->|Upstream| GW
  GW --> Up[api.githubcopilot.com<br/>api.x.ai<br/>or endpoint base URL]
```

| Crate | Purpose |
|---|---|
| `agent_core` | Shared vocabulary: `HarnessKind`, `ProviderKind`, the `route(harness, provider)` compatibility matrix, the `Harness`/`AgentProcess` traits, models, modes, and the agent event stream. |
| `providers` | The `Provider` trait (sign in/out, connect → account + models + optional gateway `Upstream`), its implementations, the endpoint and Bedrock `Registry`, `launch`, which turns a provider connection plus a route into a harness `Binding`, `copilot_auth`: GitHub device-flow login, Copilot token exchange and refresh, and model listing, and `grok_auth`: xAI device-flow login and the process-wide session that refreshes its tokens (each refresh token works once). |
| `secrets` | The OS keychain (`keyring`), with Linux fallbacks to `systemd-creds` encrypted files and the kernel keyring. |
| `bedrock` | One AWS profile and region: credentials through the AWS SDK, `aws sso login`, Claude model discovery, and `InvokeModel` with Anthropic's own request body. |
| `model_gateway` | The local model gateway (secret-protected). Serves `/v1/messages`, `/v1/responses` and `/v1/chat/completions` for every connected upstream. A request passes through when the upstream serves the model in the client's format; otherwise its format's codec (`wire`) decodes it into a wire-neutral representation (`ir`) and another codec encodes it in a format the upstream serves, preferring Messages for Claude models and Responses for the rest, and the answer comes back the same way, streamed or whole. Each format has one codec, so a harness speaking a new format needs only a codec for it. Signed reasoning (Anthropic's thinking signatures, OpenAI's encrypted reasoning) crosses formats inside the other format's opaque field, so a tool loop keeps its reasoning. Upstream rejections are repaired and retried on every route. An upstream that isn't a plain HTTP endpoint (Bedrock) answers the request itself through `Upstream::send`. |
| `remote_protocol` | The contract for controlling Girard remotely: device keys, the Noise sessions (`IKpsk2` to pair from a QR code, `KK` after), pairing offers, framing, the RPC and relay messages, sealed push payloads, plus the JSON schema and test vectors other implementations (the iOS app) must match. See [docs/remote-control.md](remote-control.md). |
| `relay` | `girard-relay`, the self-hosted server between Girard and the devices that control it: it authenticates sockets and splices end-to-end encrypted frames it can't read. A container (`crates/relay/Dockerfile`). |
| `claude_harness` | Drives `claude -p` in stream-json mode: permission prompts over the control protocol, interrupt / set-model / set-mode. |
| `codex_harness` | Drives `codex app-server` (JSON-RPC). |
| `copilot_harness` | Drives `copilot --acp` (Agent Client Protocol). |
| `web_search` | The search providers behind the `web_search` tool: DuckDuckGo's HTML page and Serper's API. |
| `girard` | The GPUI application, including `ProviderHub` (provider status and the gateway) and the settings dialog. |

Through the gateway, Claude Code is configured with a private `--settings` file (so a user's own `~/.claude/settings.json`, e.g. Bedrock config, can't override it) and the `ANTHROPIC_DEFAULT_*_MODEL` variables. Codex gets a `model_provider` override. Each harness is spawned with the gateway's key, made once per launch.

## Development

```sh
mise run check            # clippy
mise run test             # unit tests, with cargo-nextest (docs/testing.md)
mise run fake-upstream    # offline fake Anthropic API on :8765
mise run dev              # app wired to the fake upstream (no sign-in needed)
mise run perf <base-ref>  # headless benches on <base-ref> and this tree, compared in target/perf/compare.md
```

[docs/testing.md](testing.md) covers running the tests: nextest, one crate or test at a time, the opt-in suites, and the shared build caches (sccache and one CEF download) that keep new worktrees from building everything again.

`cargo test -p girard --release harness_live -- --ignored --test-threads=1` runs the live harness suite: every built-in feature, through a headless workspace, on the real harness CLIs and your own subscriptions (Claude Code by default; `GIRARD_LIVE_HARNESSES=claude,codex,copilot` for all three). `harness_live_report` compiles its outcomes into [docs/harness-integration.md](harness-integration.md), which also covers the options.

The canvas browser's Chromium comes from [`gpui_web`](https://github.com/uxsoft/gpui-web), whose build downloads CEF. Where that can't be downloaded, build without it: `cargo build -p girard --no-default-features` (or `cargo test --workspace --no-default-features`). Everything but the browser works; browser tabs say it isn't built in.

Dev-only hooks (active only with `GIRARD_DEV_UPSTREAM`, which adds a *Dev upstream* provider): `GIRARD_DEV_PROMPT` auto-sends a prompt on startup, `GIRARD_DEV_AUTO_ALLOW` auto-approves permission prompts. `GIRARD_DEV_SETTINGS=<section>` opens Settings on that section at launch (`providers`, `mcp-servers`, `general`… as in `settings_dialog/nav.rs`).

For native UI screenshots on Linux with Vulkan available, run the opt-in headless rendering checks. `cargo test -p girard workspace_ui_preview -- --ignored` shows the sidebar with a project and Settings' General and Shortcuts tabs, at two window sizes, and writes screenshots to `target/workspace-ui-test/`.

`cargo test -p girard responsive_ui_preview -- --ignored` opens every dialog and the main views (chat, canvas, rail, board) from the default window down to the smallest (760×480), and at 120% and 150% zoom. It writes screenshots to `target/responsive-ui-test/<phase>/` (`GIRARD_RESPONSIVE_PHASE`, `current` by default) and fails when a dialog's buttons or the canvas toggle end up outside the window. `GIRARD_RESPONSIVE_ONLY=ticket` limits it to the views whose names contain `ticket`. Dialogs keep their buttons in view by giving their content to `FitChildExt::fit_child` (`movable_dialog.rs`). The view's root fills by flexing (`w_full().flex_1().min_h_0()`, not `size_full()`), so what can shrink (an editor, a list, a scrolling page) does.

The README's screenshot, `docs/images/screenshot.png`, is rendered the same way: `cargo test -p girard readme_screenshot -- --ignored` draws a demo board and overwrites it. Run it after visible changes to the board.

`cargo test -p girard container_ui_preview -- --ignored` shows agents in sandboxes in Settings → Agents (their cards and the Isolation section) and Settings → Sandboxes (a build with its log, a ready image, the sandbox form with its mounts) and writes screenshots to `target/container-ui-test/`; `editor_preview` edits a Dockerfile in a canvas Editor tab and changes it on disk underneath (`target/editor-ui-test/`), and `container_card_preview` shows a session's container cards (`target/container-card-test/`). Tests leave podman alone unless `GIRARD_TEST_PODMAN=1` is set: `GIRARD_TEST_PODMAN=1 cargo test -p girard podman_runs_sessions_in_containers -- --ignored` builds a small image, starts a session container and runs commands in it (it pulls `alpine`).

`cargo test -p girard canvas_ui_preview -- --ignored` drives the canvas (toggle, add and close tabs, board view) and writes screenshots to `target/canvas-ui-test/`. `cargo test -p girard main_header_preview -- --ignored` draws every view's header at five widths into `target/main-header-test/`. `cargo test -p girard markdown_viewer_preview -- --ignored` opens a Markdown file with diagrams and math in the canvas, rewrites it, and writes screenshots to `target/markdown-viewer-test/`. `cargo test -p girard office_viewer_preview -- --ignored` opens a Word, Excel and PowerPoint document in the canvas, rewrites each, and writes screenshots to `target/office-viewer-test/`. `cargo test -p girard terminal_preview -- --ignored` opens a terminal tab running `/bin/sh`, types into it, enlarges its font and writes screenshots to `target/terminal-test/`. `cargo test -p girard diff_preview -- --ignored` opens a Diff tab on a repository with staged, unstaged and untracked changes, checks that a new file appears on the next refresh, and writes screenshots to `target/diff-test/`. `cargo test -p girard files_preview -- --ignored` opens a Files tab on a repository with a change, an untracked file and an ignored folder, expands folders, checks that a new file appears on the next refresh, and writes screenshots to `target/files-test/`. `cargo test -p girard image_viewer_preview -- --ignored` opens a conversation's Markdown image in the image viewer, steps back to a tool's screenshot at actual size and on to a Mermaid diagram, and writes screenshots to `target/image-viewer-test/`. `cargo test -p girard browser_preview -- --ignored` opens a Browser tab, clicks and types in a page, and writes screenshots to `target/browser-test/`; `cargo test -p girard browser_agent_tools -- --ignored` uses every browser tool through Girard's MCP server on a test page, checks that an agent sees and drives only its own pages, and writes screenshots to `target/browser-tools-test/`; `cargo test -p girard browser_popups -- --ignored` does the same for popups. All need `cargo build -p girard` first, since Chromium runs its helper processes from the `girard` binary, and each must run on its own (one Chromium per process). The [`gpui_web`](https://github.com/uxsoft/gpui-web) repository has a minimal browser (`cargo run --example browser`) and the platform spikes described in its `docs/webview-spikes.md`.

## App icon and packaging

The icon's source is `crates/girard/assets/app/icon.svg`. `mise run icons` (needs `rsvg-convert` and ImageMagick) renders it into the committed files in `crates/girard/resources/`. Each platform picks the icon up differently:

- **macOS**: `mise run bundle` builds `Girard.app` with `AppIcon.icns`, made from `icon-macos-1024.png`. A plain `cargo run` runs from the generated `target/<profile>/Girard Dev.app`, which has no icon, so it shows the generic one.
- **Windows**: `build.rs` embeds `icon.ico` in the executable. That covers Explorer, the taskbar and the window.
- **Linux**: the window's app id is `dev.uxsoft.Girard`, and desktops look the icon up through the matching `.desktop` file. `scripts/install-files.sh <prefix> <binary>` lays out the binary, desktop entry, AppStream metainfo and icons. The tarball and the AUR package use it, and `mise run install-linux` uses it to install under `~/.local`. After that, dev builds get the icon too. X11 also receives the icon directly from the window.

Release files are built by:

- `mise run dmg`: `target/dist/Girard-<v>-macos-arm64.dmg`. Set `APPLE_SIGNING_IDENTITY` to sign with a Developer ID (hardened runtime), and `APPLE_API_KEY_PATH`, `APPLE_API_KEY_ID` and `APPLE_API_ISSUER_ID` to notarize and staple. Without them, the app is signed ad hoc.
- `mise run tarball-macos`: `target/dist/girard-<v>-macos-arm64.tar.gz`, `Girard.app` with a `bin/girard` launcher next to it, for mise.
- `mise run package-linux`: in `target/dist`, the tarball (`girard-<v>-linux-x86_64/{bin,lib,share}`, a prefix to copy under `/usr` or `~/.local`).

The two tarballs are what `mise use -g github:uxsoft/girard-rs` installs. mise's `github:` backend picks the asset whose name matches the OS and architecture and puts its top-level `bin/` on PATH, so keep the `girard-<v>-<os>-<arch>.tar.gz` names and that layout.

The Homebrew cask and the AUR PKGBUILD are templates in `packaging/`. `scripts/render-packaging.sh` fills in the version and checksums.

## Releasing

Every push to master that passes `.github/workflows/check.yml`'s Linux jobs (clippy, the tests and the relay image) is released as the next patch version: `.github/workflows/bump.yml` runs the check, then `scripts/release.sh`, pushes its commit and tag, and starts the release on the tag. Pushes of a `Release v…` commit aren't bumped again. The same Linux jobs run on pull requests; the macOS and Windows checks run only when started by hand.

`mise run release 1.2.3` bumps the workspace version by hand (for a new minor or major version; without a version it bumps the patch), adds the AppStream release entry, commits and tags `v1.2.3`. `git push --follow-tags` then starts `.github/workflows/release.yml`, which:

1. builds the tarball and DMG on macOS and the tarball on Ubuntu 22.04,
2. publishes them with `SHA256SUMS` as a GitHub Release,
3. pushes `Casks/girard.rb` to [uxsoft/homebrew-tap](https://github.com/uxsoft/homebrew-tap) and publishes `girard-bin` to the AUR.

A release needs only the two tarballs, the files mise installs, and no secrets. Without the Developer ID secrets the macOS app is signed ad hoc and there is no DMG or cask: Gatekeeper blocks an unsigned download from a browser or Homebrew, but not one from mise. The cask and AUR steps are skipped without their secrets.

These repository secrets turn on the rest:

| Secret | For |
|---|---|
| `APPLE_CERTIFICATE_P12_BASE64`, `APPLE_CERTIFICATE_PASSWORD` | The exported *Developer ID Application* certificate. |
| `APPLE_SIGNING_IDENTITY` | e.g. `Developer ID Application: Name (TEAMID)`. |
| `APPLE_API_KEY_P8_BASE64`, `APPLE_API_KEY_ID`, `APPLE_API_ISSUER_ID` | An App Store Connect API key, for notarization. |
| `HOMEBREW_TAP_TOKEN` | A token that can push to `uxsoft/homebrew-tap`. |
| `AUR_SSH_PRIVATE_KEY`, `AUR_USERNAME`, `AUR_EMAIL` | The AUR account that maintains the packages. |

Running the workflow by hand on a branch (*Actions → Release → Run workflow*) is a dry run. It builds everything and keeps the files as workflow artifacts. Without the Apple secrets, the app is signed ad hoc.
