# Wisp

A desktop agent orchestrator in the spirit of the GitHub Copilot app, built in Rust with [GPUI](https://www.gpui.rs/) (via `gpui-kit`).
Sign in with your **Claude**, **ChatGPT** or **GitHub Copilot** subscription — or add any **OpenAI-compatible endpoint** (OpenRouter, a local server, …) — and run multiple coding agents side by side, each in its own folder. Every session picks its own **harness** (Claude Code, Codex or Copilot CLI) and **model**.

## Quick start

```sh
mise install          # Rust toolchain + Claude Code CLI
mise run run          # build & launch (debug)
mise run bundle       # macOS: target/release/Wisp.app
```

1. Open **Settings** (gear in the sidebar footer, **⌘,** or *Wisp → Settings…*) and, on the **Providers** tab, sign in to one or more subscriptions or add an endpoint.
2. Click **+** and pick a folder to start a session.
3. In the composer choose a harness, a model and a mode, type a task, press **Enter**.

## Providers and harnesses

A **provider** is where models come from; a **harness** is the agent CLI that does the work. They are independent: any harness can use any provider whose models it can reach, either natively or through Wisp's local gateway.

| Provider | Sign-in | Claude Code | Codex | Copilot CLI |
|---|---|---|---|---|
| Claude subscription | `claude auth login` (browser) | native | – | – |
| ChatGPT subscription | Codex ChatGPT login (browser) | – | native | – |
| GitHub Copilot | GitHub device flow | via gateway | via gateway | native |
| OpenAI-compatible endpoint | base URL + API key | via gateway | via gateway | direct (BYOK) |

- **Settings → Providers** shows each provider's account, status and models, with *Sign in*, *Sign out*, *Refresh*, and *Edit* / *Remove* for endpoints. Presets fill in common endpoints such as OpenRouter.
- **Settings → Harnesses** shows which CLIs are installed and which providers each one can use.
- **Settings → MCP servers** lists the MCP servers every harness gets: a local command (stdio) with environment variables, or a remote URL (streamable HTTP) with headers. Each can be switched off; changes apply to new sessions. *General* is a placeholder for now.
- The composer lists only harnesses that are installed and have a connected provider, and only models from those providers. The last harness and model used become the defaults for new sessions. The harness is fixed once a session has messages; the model can still change.

Secrets live in the system keychain (macOS Keychain, Windows Credential Manager, the Secret Service on Linux): the GitHub token under `dev.zedpilot.github`, endpoint API keys under `dev.zedpilot.provider.<id>`, and MCP environment variable and header values under `dev.zedpilot.mcp.<id>` (`mcp.json` only holds their names). Subscription sign-ins are owned by the CLIs themselves.

Secrets reach the harnesses through the process environment or stdin, never the command line: Claude Code gets an `--mcp-config` file of `${ZP_MCP_…}` references it expands from its environment, Codex gets `-c` overrides naming variables (`env_vars`, `env_http_headers`), and Copilot CLI gets the servers over ACP.

On Linux without a Secret Service (no GNOME Keyring, or KWallet without its Secret Service enabled), secrets fall back to the kernel keyring: in memory only, forgotten on reboot. Settings shows a warning when that happens. Keys saved by versions before the Secret Service switch were in the kernel keyring and need to be entered again.

## Features

- **Modes** – each harness exposes its own permission modes (for Claude Code: *Manual*, *Accept edits*, *Plan*, *Auto*). Tool calls that need permission show Allow / Always allow / Deny cards, and plans can be approved into any non-plan mode.
- **Multi-session sidebar** with live status (working / needs input / error), transcripts persisted as JSON, and conversations resumed across restarts.
- Streaming markdown, collapsible thinking and tool-call rows, question cards, per-turn time/turns/tokens footer.

## Architecture

```mermaid
flowchart LR
  UI[GPUI app<br/>sidebar · transcript · composer · settings] --> H[Harness trait<br/>Claude Code · Codex · Copilot CLI]
  UI --> PR[Provider trait<br/>Claude · ChatGPT · Copilot · OpenAI-compatible]
  H -->|native auth| Vendor[Anthropic / OpenAI / Copilot]
  H -->|Messages · Responses · Chat| GW[Local gateway<br/>127.0.0.1:random]
  PR -->|Upstream| GW
  GW --> Up[api.githubcopilot.com<br/>or endpoint base URL]
```

| Crate | Purpose |
|---|---|
| `agent_core` | Shared vocabulary: `HarnessKind`, `ProviderKind`, the `route(harness, provider)` compatibility matrix, the `Harness`/`Session` traits, models, modes, and the agent event stream. |
| `providers` | The `Provider` trait (sign in/out, connect → account + models + optional gateway `Upstream`), the four implementations, the endpoint `Registry`, and `launch`, which turns a provider connection plus a route into a harness `Binding`. |
| `secrets` | The OS keychain (`keyring`), with the Linux kernel-keyring fallback. |
| `copilot_auth` | GitHub device-flow login, keychain storage, Copilot token exchange/refresh, user and model listing. |
| `copilot_proxy` | The local gateway (secret-protected). Serves `/v1/messages`, `/v1/responses` and `/v1/chat/completions` for every connected upstream, translating between the Messages, Responses and Chat Completions wire formats where an upstream lacks one. |
| `claude_harness` | Drives `claude -p` in stream-json mode: permission prompts over the control protocol, interrupt / set-model / set-mode. |
| `codex_harness` | Drives `codex app-server` (JSON-RPC). |
| `copilot_harness` | Drives `copilot --acp` (Agent Client Protocol). |
| `zedpilot` | The GPUI application, including `ProviderHub` (provider status and the gateway) and the settings dialog. |

Through the gateway, Claude Code is configured with a private `--settings` file (so a user's own `~/.claude/settings.json`, e.g. Bedrock config, can't override it) and the `ANTHROPIC_DEFAULT_*_MODEL` variables. Codex gets a `model_provider` override. Each harness is spawned with a per-session gateway key.

## Configuration

| Variable | Meaning |
|---|---|
| `ZEDPILOT_CLAUDE_PATH` / `ZEDPILOT_CODEX_PATH` / `ZEDPILOT_COPILOT_PATH` | Paths to the harness binaries (otherwise PATH and common mise/npm/native install locations are searched). |
| `ZEDPILOT_GITHUB_TOKEN` | GitHub OAuth token to use instead of the keychain (must be a Copilot-enabled token from the device flow). |
| `ZEDPILOT_DATA_DIR` | Where sessions, settings and endpoints are stored (default: OS data dir + `/zedpilot`). |
| `RUST_LOG` | Log filter, e.g. `zedpilot=debug,providers=debug,copilot_proxy=debug`. |

## Development

```sh
mise run check            # clippy
mise run test             # unit tests
mise run fake-upstream    # offline fake Anthropic API on :8765
mise run dev              # app wired to the fake upstream (no sign-in needed)
cargo run -p claude_harness --example smoke -- --fake http://127.0.0.1:8765   # headless harness test
cargo run -p claude_harness --example smoke -- --model claude-sonnet-4.5       # same, live via Copilot
```

Dev-only hooks (active only with `ZEDPILOT_DEV_UPSTREAM`, which adds a *Dev upstream* provider): `ZEDPILOT_DEV_PROMPT` auto-sends a prompt on startup, `ZEDPILOT_DEV_AUTO_ALLOW` auto-approves permission prompts. `ZEDPILOT_DEV_SETTINGS=<tab index>` opens Settings on that tab at launch.

## App icon and packaging

The icon's source is `crates/zedpilot/assets/app/icon.svg`. `mise run icons` (needs `rsvg-convert` and ImageMagick) renders it into the committed files in `crates/zedpilot/resources/`. Each platform picks the icon up differently:

- **macOS**: `mise run bundle` builds `Wisp.app` with `AppIcon.icns`, made from `icon-macos-1024.png`. A plain `cargo run` shows the generic icon.
- **Windows**: `build.rs` embeds `icon.ico` in the executable. That covers Explorer, the taskbar and the window.
- **Linux**: the window's app id is `dev.zedpilot.Zedpilot`, and desktops look the icon up through the matching `.desktop` file. `mise run install-linux` installs the binary, desktop entry and icons under `~/.local`. After that, dev builds get the icon too. X11 also receives the icon directly from the window.

## Notes

- The Copilot API used by the gateway is the same one used by Copilot editor integrations; it is not a documented public API and may change. Use it within the terms of your Copilot subscription.
- Networks that intercept TLS are supported: HTTP uses the platform TLS stack (system trust store).
