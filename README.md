# Zedpilot

A desktop agent orchestrator in the spirit of the GitHub Copilot app, built in Rust with [GPUI](https://www.gpui.rs/) (via `gpui-kit`).
Sign in with your **GitHub Copilot subscription** and run multiple **Claude Code** agents side by side, each in its own folder, with a model selector and Claude Code's Manual / Accept edits / Plan / Auto modes.

## Quick start

```sh
mise install          # Rust toolchain + Claude Code CLI
mise run run          # build & launch (debug)
mise run bundle       # macOS: target/release/Zedpilot.app
```

1. Click **Sign in with GitHub**. A device code is shown and copied to the clipboard; enter it at github.com/login/device.
   The GitHub token is stored in the system keychain (`dev.zedpilot.github`).
2. Click **+** and pick a folder to start a session.
3. Choose a model and a mode, type a task, press **Enter**.

## Features

- **Copilot sign-in** – GitHub OAuth device flow → short-lived Copilot API token (auto-refreshed).
- **Claude harness** – each session runs `claude` (Claude Code CLI) in stream-json mode; conversations are resumed across restarts.
- **Model selector** – lists the Claude models enabled for your Copilot plan; switch per session, even mid-conversation.
- **Modes** – Claude Code's own permission modes:
  - *Manual* – every tool call that needs permission shows an Allow / Always allow / Deny card.
  - *Accept edits* – file edits are approved automatically; other tools still ask.
  - *Plan* – Claude explores read-only and proposes a plan; approve it to continue in Auto, Accept edits or Manual.
  - *Auto* – Claude Code's auto-mode classifier reviews each action: safe ones run, risky ones are blocked or brought to you for approval.
- **Multi-session sidebar** with live status (working / needs input / error), transcripts persisted as JSON.
- Streaming markdown, collapsible thinking and tool-call rows, `AskUserQuestion` cards, per-turn time/turns/tokens footer.

## Architecture

```mermaid
flowchart LR
  UI[GPUI app<br/>sidebar · transcript · composer] -->|stdin/stdout stream-json| CC[claude CLI<br/>one per session]
  CC -->|Anthropic Messages API<br/>ANTHROPIC_BASE_URL| P[Local proxy<br/>127.0.0.1:random]
  P -->|Copilot token| API[api.githubcopilot.com<br/>/v1/messages or /chat/completions]
  UI --> A[copilot_auth<br/>device flow · keychain · models]
  A --> P
```

| Crate | Purpose |
|---|---|
| `copilot_auth` | Device-flow login, keychain storage, Copilot token exchange/refresh, user & model listing. |
| `copilot_proxy` | Localhost Anthropic-compatible server (secret-protected). Forwards `/v1/messages` to Copilot, translating to/from `/chat/completions` for models that don't support the Messages endpoint. |
| `claude_harness` | Spawns and drives `claude -p --input-format stream-json --output-format stream-json`, typed events, permission prompts via the control protocol, interrupt / set-model / set-mode. |
| `zedpilot` | The GPUI application. |

Claude Code is pointed at the proxy through a private `--settings` file (so a user's own `~/.claude/settings.json`, e.g. Bedrock config, can't override it) and the `ANTHROPIC_DEFAULT_*_MODEL` variables are mapped to the models Copilot offers.

## Configuration

| Variable | Meaning |
|---|---|
| `ZEDPILOT_CLAUDE_PATH` | Path to the `claude` binary (otherwise PATH and common mise/npm/native install locations are searched). |
| `ZEDPILOT_GITHUB_TOKEN` | GitHub OAuth token to use instead of the keychain (must be a Copilot-enabled token from the device flow). |
| `ZEDPILOT_DATA_DIR` | Where sessions/settings are stored (default: OS data dir + `/zedpilot`). |
| `RUST_LOG` | Log filter, e.g. `zedpilot=debug,copilot_proxy=debug`. |

## Development

```sh
mise run check            # clippy
mise run test             # unit tests
mise run fake-upstream    # offline fake Anthropic API on :8765
mise run dev              # app wired to the fake upstream (no sign-in needed)
cargo run -p claude_harness --example smoke -- --fake http://127.0.0.1:8765   # headless harness test
cargo run -p claude_harness --example smoke -- --model claude-sonnet-4.5       # same, live via Copilot
```

Dev-only hooks (active only with `ZEDPILOT_DEV_UPSTREAM`): `ZEDPILOT_DEV_PROMPT` auto-sends a prompt on startup, `ZEDPILOT_DEV_AUTO_ALLOW` auto-approves permission prompts.

## Notes

- The Copilot API used here is the same one used by Copilot editor integrations; it is not a documented public API and may change. Use it within the terms of your Copilot subscription.
- Networks that intercept TLS are supported: HTTP uses the platform TLS stack (system trust store).
