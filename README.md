# Girard

A desktop agent orchestrator in the spirit of the GitHub Copilot app, built in Rust with [GPUI](https://www.gpui.rs/) (via `gpui-kit`).
Sign in with your **Claude**, **ChatGPT** or **GitHub Copilot** subscription — or add any **OpenAI-compatible endpoint** (OpenRouter, a local server, …) — and run multiple coding agents side by side, each in its own folder. Every session picks its own **harness** (Claude Code, Codex or Copilot CLI) and **model**.

![Girard's Kanban board, with tickets from the Backlog to Done](docs/images/screenshot.png)

## Install

With [mise](https://mise.jdx.dev), on x86_64 Linux or Apple Silicon macOS:

```sh
mise use -g github:uxsoft/girard-rs
girard
```

`mise upgrade` keeps it up to date. mise installs the `girard` command only. For an app menu, Dock or Launchpad entry, use one of these packages instead:

| Platform | How |
|---|---|
| macOS (Apple Silicon) | `brew install --cask uxsoft/tap/girard`, or open the `.dmg` and drag Girard to Applications. |
| Ubuntu 22.04+ / Debian | Download `girard_<version>_amd64.deb`, then run `sudo apt install ./girard_<version>_amd64.deb`. |
| Arch | `yay -S girard-bin` (prebuilt) or `yay -S girard-git` (built from source). |
| Any x86_64 Linux | `Girard-<version>-x86_64.AppImage`. Run it directly. For the app menu and dock icon, integrate it with a tool such as Gear Lever. |

Every file is on the [Releases page](https://github.com/uxsoft/girard-rs/releases).

Install the harness CLIs separately: Claude Code, `npm i -g @openai/codex`, `npm i -g @github/copilot`. When Girard starts from the Dock or an app launcher, it loads your login shell's environment, so it finds the CLIs and `node` on the PATH your shell sets up.

Then follow [Getting started](docs/user-guide.md#getting-started) to sign in and run your first ticket.

## Run locally

```sh
mise install              # Rust toolchain, Claude Code CLI and test tools
mise run run              # build and launch (debug)
mise run fake-upstream    # offline fake Anthropic API on :8765…
mise run dev              # …and the app wired to it, no sign-in needed
mise run check            # clippy
mise run test             # unit tests, with cargo-nextest
mise run bundle           # macOS: target/release/Girard.app
```

The first build downloads Chromium (CEF) for the canvas browser. Where that isn't possible, build with `cargo build -p girard --no-default-features`; everything but the browser works.

## Documentation

- [User guide](docs/user-guide.md): the Kanban workflow, automations, providers and harnesses, MCP servers, features and configuration.
- [Architecture and development](docs/development.md): the crates, tests, packaging and releases.
- More in [docs/](docs/): [testing](docs/testing.md), [performance](docs/performance.md), [remote control](docs/remote-control.md), [computer use](docs/computer-use.md), [harness integration](docs/harness-integration.md).

## Notes

- The Copilot API used by the gateway is the same one used by Copilot editor integrations; it is not a documented public API and may change. Use it within the terms of your Copilot subscription.
- Networks that intercept TLS are supported: HTTP uses the platform TLS stack (system trust store).
