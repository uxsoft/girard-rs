# Harness integration

How Girard's built-in features work with each harness: Claude Code, Codex and
Copilot CLI. Every row is a live scenario in
[`workspace/harness_live`](../crates/girard/src/workspace/harness_live/). Each
scenario opens a headless Girard workspace on a throwaway data folder and a
one-commit Git project, then drives the **real** harness CLI, on your **own** subscription or on a
scripted model, through Girard's normal paths: the composer's send, the cards'
answers, Kanban transitions, the `girard` MCP server and the user's MCP
servers. Assertions check what Girard did (a ticket saved, a file written, a
card shown, a canvas tab opened) and never the wording of the model's replies.
The only exception is a code word the agent could only know if the feature
worked.

## Running it

```sh
# Claude Code only (the default), then the report.
cargo test -p girard --release harness_live -- --ignored --test-threads=1
cargo test -p girard --release harness_live_report -- --ignored

# Every harness. Codex needs `codex login`; Copilot needs Girard's Copilot
# sign-in (Settings → Providers, or `mise run login`).
GIRARD_LIVE_HARNESSES=claude,codex,copilot \
  cargo test -p girard --release harness_live -- --ignored --test-threads=1
```

Without subscriptions, simulate it:

```sh
mise run harness-sim     # or scripts/harness-sim.sh
```

The simulation runs every scenario on all three real CLIs against
[`fixtures/fake_model.py`](../crates/girard/src/workspace/harness_live/fixtures/fake_model.py),
a deterministic model that answers each scenario's prompt with the tool calls
and replies a capable model would make. It takes every answer from what the
agent actually received: the history, tool results, attachments. Tool names
come from the tools each request offers, never from the harness. The fake is
Girard's dev provider (`GIRARD_DEV_UPSTREAM`). Claude Code and Codex reach it
through Girard's gateway on the Messages API, Codex's Responses translated as
on the real Codex-on-Copilot route. Copilot CLI reaches it through the
gateway on Chat Completions (BYOK), in place of its own sign-in. The harnesses run on
throwaway configuration folders (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`,
`COPILOT_HOME`) and a keyring of their own. Each request the model got is
logged to `target/harness-live/fake-requests.jsonl`. It shows Girard and the
CLIs working, not how a real model reads the prompts; the report marks its
results as simulated.

- `GIRARD_LIVE_ONLY=id,id` runs only those scenarios, and `GIRARD_LIVE_SKIP=id,id`
  leaves them out.
- `GIRARD_LIVE_<CLAUDE|CODEX|COPILOT>_MODEL` picks the model. The default is
  the newest Haiku for Claude Code and the account's default for the others.
- `GIRARD_LIVE_<CLAUDE|CODEX|COPILOT>_PROVIDER` picks the provider. The default
  is the harness's own sign-in (`claude`, `chatgpt`, `copilot`). Any other
  provider goes through Girard's gateway. For example, to run Codex and Copilot
  CLI on Claude Haiku from a Copilot subscription:
  `GIRARD_LIVE_CODEX_PROVIDER=copilot GIRARD_LIVE_CODEX_MODEL=claude-haiku-4.5
  GIRARD_LIVE_COPILOT_MODEL=claude-haiku-4.5`.
- The `browser` scenario needs a built app binary
  (`cargo build -p girard --release`). The embedded browser starts once per
  test process, so run it on its own for each harness (`harness-sim.sh` does).
  `GIRARD_TEST_PODMAN=1 GIRARD_LIVE_SANDBOX=<folder>` runs its agent in the sandbox
  of that folder (a `Dockerfile` and `config.json`, as in `~/.girard/sandboxes`).
- Linux only, like the other headless workspace tests. It needs Vulkan
  (lavapipe works).

Outcomes are appended to `target/harness-live/results.jsonl`. The report
shows the latest outcome per scenario and harness. A failed cell is retried
once, and a pass on the retry is shown as ⚠️ with the first failure. Any
outcome other than a pass writes the conversation to
`target/harness-live/dumps/<scenario>-<Harness>.json`.

On subscriptions, the harnesses run on your real configuration (`~/.claude`,
`~/.codex`, Copilot's sign-in), because that's where the sign-in lives. A test agent can
therefore see your other local sessions, and Claude Code's own
cross-session messaging can reach them. In one run, a test agent answered a
Girard message through that channel and its "OK" landed in another session.
The suite also writes the harnesses' own conversation logs for its
throwaway folders.

Claude Code 2.1.310 refuses any shell command containing `sleep N`, so the
scenarios that need a long-running command wait in Python instead.

A harness that isn't installed or signed in is recorded as skipped, not
failed. Its column then shows ⏸ and what the code suggests it would do, taken
from each scenario's `expected` list. A run that contradicts that prediction
says so in the notes.

## Local models (Ollama)

Ollama is a built-in provider (`crates/providers/src/ollama`). Every harness
reaches it through Girard's gateway:

- **Context window.** Ollama's OpenAI-compatible API can't set a model's
  context window per request, and its default cuts off a harness's system
  prompt. Before the first request for a model, the gateway
  (`Upstream::prepare`, once even when requests arrive together) has Ollama
  create `girard/<model>` from it and sends requests there (`map_model`).
  Its `num_ctx` is the model's own maximum, cut to what this computer's
  memory holds beside the weights: the key/value cache per token comes from
  the model's shape in `/api/show` (`ollama::context_window`), with 16K as
  the floor and 32K when the shape is unknown. The copy shares the model's
  files and is deleted with it.
- **The server.** `OLLAMA_HOST`, read as Ollama's own CLI reads it, else
  `localhost:11434`.
- **Auto mode.** Claude Code's own auto mode needs a Claude model and the
  server-side `safeguards` check (its local classifier fallback, opted into
  with `CLAUDE_CODE_AUTO_MODE_SERVER=0`, is being retired). On every gateway
  upstream that doesn't answer that check (`Upstream::answers_safeguards`:
  Ollama, Copilot, OpenAI-compatible, a custom Anthropic endpoint, Bedrock
  once it refuses) `providers::auto_by_girard` holds: Girard runs
  Claude Code in `acceptEdits`, reports it as Auto, and reviews each
  permission request with the session's own model
  (`session/auto_review.rs`). Allowed and denied requests are answered at
  once; uncertain ones, errors and timeouts become the usual card, as does
  one whose session left auto mode while it was reviewed. Review requests
  carry `x-girard-initiator: agent`, so Copilot doesn't bill them as premium
  requests, and go again without a strict `response_format` if the upstream
  refuses one. An upstream that refuses `safeguards` for a model (Bedrock,
  Anthropic's API on an older model or key) gets the request again without
  them and their beta, and keeps the refusal for an hour
  (`Upstream::refused_safeguards`). Since whether Girard reviews depends on the
  model and on those refusals, a session whose next message's spawn context
  says otherwise restarts its idle process first (`restart_if_reviewer_changed`).
  Under *Harness default*, Codex keeps
  its own `auto_review` reviewer, which runs on the same local model through
  the gateway. Copilot CLI has no auto mode of its own: Girard's `auto` runs
  it as ACP `agent` (`copilot_harness::acp_mode`) and Girard's reviewer
  answers; its autopilot (full access) works on any model.
- **Auto mode's decider.** Settings › Auto mode (`auto_mode_settings.rs`,
  saved in `auto-mode.json` by `auto_mode::Decider`) picks who decides:
  *Harness default* (the above), *Session's model*, *A model* (any model of
  a provider the gateway serves, through its OpenAI base) or a *Decision
  model* behind TypeSafe's `POST /v1/systemone` (hosted Jev, or Laya and
  Ollaya on this computer; `session/auto_review/decision_model.rs`), asked
  one `choice` question (allow / deny / ask) and trusted only above its
  threshold. Any but the default sets `auto_by_girard` for every harness:
  Codex then runs auto with `approvalsReviewer: "user"`, so its approvals
  reach Girard. The decision model's key is in the keychain
  (`dev.uxsoft.girard.auto-decider`, read off the UI thread by
  `ProviderHub::load_decider`). A decider Girard can't reach (a model whose
  provider isn't connected, a decision model without an address or model,
  or the session's model on a Claude subscription or ChatGPT) falls back to
  the harness default (`ProviderHub::effective_decider`), so no session loses
  its harness's own reviewer; the table in Settings shows the same. The
  address and model are saved on blur or Enter, not per keystroke. Changing
  whether Girard reviews restarts an idle process before its next message;
  changing only which decider swaps it in place. In auto, Girard's own
  harness edits files inside the working directory without asking, as Claude
  Code's `acceptEdits` does, but only in a git repository and never files
  that configure or run code (`.git`, `.vscode`, `.claude`, `.husky`,
  `.cargo`, `.github`, `.envrc`, `.mcp.json` and the like;
  `girard_harness::fs::edits_workspace`): those go to the decider.
- **Web search.** As on every gateway provider, the harnesses' own search
  needs their vendor's servers and is off. Agents search with Girard's
  `web_search` tool, which any model that calls tools can use.
- **Ollama missing or stopped.** The provider reports it as a state
  (`ProviderStatus::Unavailable`, carrying `OllamaStatus`) rather than an
  error, and a chat on a local model shows a banner rather than starting.
  Girard looks for Ollama again only while something waits for it: the
  Providers page while it shows, and a chat on a local model, backing off
  from 5 seconds to a minute. Downloads and deletes reach every model
  picker through the provider hub, Settings open or not.
- **Checked live** (Ollama 0.40.21, gemma4 7.5B, 2026-12-09): the
  `live_ollama*` tests in `providers` (list, search, pull, delete, a tool
  call through the gateway) and `session::auto_review` (allow, deny and ask
  verdicts) pass. In the live suite, `start_stream`, `question`,
  `perm_allow`, `modes` and `web_search` pass on Claude Code and Codex.
  Copilot CLI passes all but `web_search`, which fails as on every
  provider (above), and `start_stream`, where the short reply came in one
  chunk. A small model may answer Plan mode with a plan when asked only
  for a reply.

## Results

<!-- harness-live:begin (generated by harness_live_report) -->

| Harness | CLI | Model | Last run | ✅ | ⚠️ | ❌ | ➖ | ⏸ |
|---|---|---|---|---|---|---|---|---|
| Claude Code | 2.1.345 (Claude Code) | claude-haiku-4.5 via dev (simulated) | 2026-12-12 | 38 | 2 | 3 | 0 | 0 |
| Codex | codex-cli 0.175.0 | claude-haiku-4.5 via dev (simulated) | 2026-12-12 | 39 | 2 | 1 | 1 | 0 |
| Copilot CLI | GitHub Copilot CLI 1.0.125. | claude-haiku-4.5 via dev (simulated) | 2026-12-12 | 36 | 2 | 3 | 1 | 1 |
| Girard | built in (0.1.47) | claude-haiku-4.5 via dev (simulated) | 2026-12-12 | 42 | 0 | 0 | 0 | 1 |

**Simulated:** the model was the suite's scripted fake (`harness_live/fixtures/fake_model.py`), which answers each scenario's prompt with the tool calls and replies a capable model would make. The CLIs, Girard and its gateway were real.

✅ pass · ⚠️ works with a caveat (or passed on the retry) · ❌ fail · ➖ not applicable by design · ⏸ not run here; the icon after it is what the code suggests, not a result

### Conversation

| Feature | Scenario | Mechanism | Claude Code | Codex | Copilot CLI | Girard | Notes |
|---|---|---|:-:|:-:|:-:|:-:|---|
| Start, stream text, finish the turn | `start_stream` | harness events → transcript | ✅ | ✅ | ✅ | ✅ |  |
| Resume the conversation after a restart | `resume` | `SpawnRequest.resume` (`--resume`, `thread/resume`, `session/load`) | ✅ | ✅ | ✅ | ✅ |  |
| Stop right after sending | `interrupt_early` | `AgentProcess::interrupt`, killed after `STOP_GRACE` | ✅ | ✅ | ✅ | ✅ |  |
| Stop a running shell command | `interrupt_mid` | `AgentProcess::interrupt` (Codex keeps the turn's commands running; Girard ends them with `thread/backgroundTerminals/terminate`) | ✅ | ✅ | ✅ | ✅ |  |
| Send a queued message into the running turn | `steer` | `AgentProcess::steer` (Claude: a stream-json message with priority `next`; Codex: `turn/steer`), else interrupt and resend | ✅ | ✅ | ⚠️ | ✅ | **Copilot:** delivered by interrupting the turn and resending — why: not built with `.steering()`: interrupt and resend (`CopilotHarness::spawn`) |
| Switch the model mid-conversation | `model_switch` | `AgentProcess::set_model`, else restart and resume | ❌ | ❌ | ✅ | ✅ | **Claude:** the conversation didn't survive the switch: OK<br>**Codex:** the conversation didn't survive the switch: OK — why: the switch restarts Codex, and the next turn is refused while the old process is still ending: "Failed to start Codex: Codex is still ending" (session/lifecycle.rs) |
| Change reasoning effort | `effort_switch` | `AgentProcess::set_effort`, else restart and resume | ✅ | ✅ | ✅ | ✅ |  |
| Change reasoning effort behind Girard's gateway | `effort_switch_gateway` | explicit-effort header (`x-girard-explicit-effort`), so repairs keep it | ✅ | ✅ | ⏸ ✅ | ✅ |  |
| `/clear` starts a new conversation | `slash_clear` | slash command → `ConversationReset` (Codex and Copilot: a new thread or session) | ✅ | ✅ | ✅ | ✅ |  |
| Context window popover | `context_usage` | `request_context_usage` or pushed `ContextUsage` | ✅ | ⚠️ | ⚠️ | ✅ | **Codex:** a total only (23310 of Some(190000)), no breakdown — why: pushes a total only, no breakdown (`context_usage` in codex_harness/src/events.rs)<br>**Copilot:** a total only (28693 of Some(136000)), no breakdown — why: pushes a total only, no breakdown (`context_usage` in copilot_harness/src/events.rs) |
| Token use and API-price estimate | `token_tally` | harness logs (`token_usage.rs`; Copilot's `session.usage_record`), else turn footers | ✅ | ✅ | ✅ | ✅ |  |
| Keep working while a command runs in the background | `background_shell` | `background_tasks_changed` → `Event::BackgroundTasks`; the CLI's own turn on `task_notification` → `Event::TurnStarted` | ✅ | ➖ | ➖ | ✅ | **Codex:** no background shell commands<br>**Copilot:** no background shell commands |

### Permissions and modes

| Feature | Scenario | Mechanism | Claude Code | Codex | Copilot CLI | Girard | Notes |
|---|---|---|:-:|:-:|:-:|:-:|---|
| Permission card: Allow | `perm_allow` | `PermissionRequest` → card → `respond_permission` | ✅ | ✅ | ✅ | ✅ |  |
| Permission card: Deny | `perm_deny` | `PermissionRequest` → card → `respond_permission` | ✅ | ✅ | ✅ | ✅ |  |
| Permission card: Always allow | `perm_always` | `AllowAlways` (`updatedPermissions`, `acceptForSession`, ACP allow_always) and the session's allow list | ✅ | ✅ | ✅ | ✅ |  |
| Every mode can be switched to and runs a turn | `modes` | `Harness::modes` less the model's `unsupported_modes` → `AgentProcess::set_mode` | ⚠️ | ✅ | ✅ | ✅ | **Claude:** offered but refused on claude-haiku-4.5: auto became plan (Claude Code rejected the request: Cannot set permission mode to auto: auto mode unavailable for this model / Claude Code started in Plan mode instead of Auto.) |
| Plan mode doesn't change files | `plan_refuses_writes` | the harness's plan mode | ⚠️ | ✅ | ✅ | ✅ | **Claude:** plan mode asks rather than refuses: a permission card for Write — allowing it would change files while planning |
| Plan card: approve and implement | `plan_approve` | `ExitPlanMode` (native for Claude, synthetic for Codex), or a `<proposed_plan>` reply for Copilot → `respond_plan` | ✅ | ✅ | ✅ | ✅ |  |
| Plan card: keep planning | `plan_reject` | `respond_plan(None)` → deny with interrupt | ✅ | ✅ | ✅ | ✅ |  |
| Girard's tools run without asking | `girard_tools_trusted` | trusted MCP server (`permissions.allow`, `default_tools_approval_mode`, `--allow-tool`) | ✅ | ✅ | ✅ | ✅ |  |

### Cards and attachments

| Feature | Scenario | Mechanism | Claude Code | Codex | Copilot CLI | Girard | Notes |
|---|---|---|:-:|:-:|:-:|:-:|---|
| Question card | `question` | `AskUserQuestion` (native for Claude, `requestUserInput` for Codex, Girard's `ask_user` MCP tool for Copilot) → `submit_answers` | ✅ | ✅ | ✅ | ✅ |  |
| To-do list above the composer | `todos` | `TodoWrite`/`TaskCreate`, Codex `turn/plan/updated`, ACP `plan` | ✅ | ✅ | ✅ | ✅ |  |
| Attach a picture | `attach_image` | `Attachment` → base64 block, `localImage`, or ACP image | ✅ | ✅ | ✅ | ✅ |  |
| Attach a file | `attach_file` | file paths listed in the message | ✅ | ✅ | ✅ | ✅ |  |
| Subagent calls nest under their launcher | `subagents` | `parent_tool_use_id` (Codex: `collabAgentToolCall` and the subagent's thread) | ✅ | ✅ | ❌ | ✅ | **Copilot:** the subagent's findings never reached the chat; tools: ["List the files", "Task completion"]<br>**Copilot:** differs from the code analysis (⚠️ ACP tool calls carry no parent or agent (CLI 1.0.105): the findings arrive, the subagent's calls aren't nested) |

### Girard tools

| Feature | Scenario | Mechanism | Claude Code | Codex | Copilot CLI | Girard | Notes |
|---|---|---|:-:|:-:|:-:|:-:|---|
| List sessions and message one | `intercom` | `list_sessions`, `send_message` → `Session::deliver` | ✅ | ✅ | ✅ | ✅ |  |
| Create, list and edit tickets | `tickets` | `create_ticket`, `list_tickets`, `edit_ticket` | ✅ | ✅ | ✅ | ✅ |  |
| Open a Markdown file in the canvas | `canvas` | `open_markdown` | ✅ | ✅ | ✅ | ✅ |  |
| Open and read an Office document | `documents` | `open_document`, `read_document` | ✅ | ✅ | ✅ | ✅ |  |
| Web search | `web_search` | `web_search` (DuckDuckGo or Serper) | ✅ | ✅ | ✅ | ⏸ ✅ |  |
| Use a global skill without asking | `skills_index` | skills index in the message context, `read_dirs` (Claude `--add-dir`; Codex and Copilot approve reads inside them) | ❌ | ✅ | ✅ | ✅ | **Claude:** the agent didn't use the skill: I don't know it. |
| List and save skills | `skills_tools` | `list_skills`, `save_skill` | ✅ | ✅ | ✅ | ✅ |  |
| Schedule, list, cancel and receive a wake-up call | `wakeups` | `schedule_wakeup`, `list_wakeups`, `cancel_wakeup` → `Sender::Wakeup` | ✅ | ✅ | ✅ | ✅ |  |
| A switched-off tool group is gone | `tool_gating` | `girard_tools.json` → `tools/list` and `tools/call` checks | ✅ | ✅ | ✅ | ✅ |  |
| Drive the canvas browser | `browser` | `browser_*` → `AgentBrowser` over Girard's CDP proxy | ✅ | ✅ | ✅ | ✅ |  |

### MCP servers

| Feature | Scenario | Mechanism | Claude Code | Codex | Copilot CLI | Girard | Notes |
|---|---|---|:-:|:-:|:-:|:-:|---|
| Add and test an MCP server through Girard's tools | `mcp_manage` | `create_mcp_server` → approval card → `test_mcp_server` | ✅ | ✅ | ✅ | ✅ |  |
| A local MCP server gets its secret, kept off command lines | `mcp_stdio_secret` | stdio server env (`${GIRARD_MCP_…}` refs, renamed `env_vars`, private file) | ✅ | ✅ | ✅ | ✅ |  |
| A remote MCP server gets its secret header | `mcp_http_secret` | HTTP server headers (`headers`, `env_http_headers`) | ✅ | ✅ | ✅ | ✅ |  |
| A server that fails to start is reported | `mcp_startup_failure` | `Init.mcp_problems`, a later `McpProblems` (Codex's startup status, Copilot's log), or Girard's check that stdio commands resolve → error notice | ✅ | ✅ | ✅ | ✅ |  |
| Trusting an MCP server from its permission card | `mcp_trust` | `PermissionRequest.mcp_server` → Trust button → `McpServerConfig::trusted` (Codex: `mcpServer/elicitation/request` with `codex_approval_kind`; Copilot: the server in the `tool_call`'s title) | ✅ | ✅ | ✅ | ✅ |  |

### Workflows

| Feature | Scenario | Mechanism | Claude Code | Codex | Copilot CLI | Girard | Notes |
|---|---|---|:-:|:-:|:-:|:-:|---|
| Ticket: plan, approve, implement | `ticket_flow` | `PLAN_INSTRUCTIONS` + `<girard_plan>` capture → In Progress | ✅ | ✅ | ❌ | ✅ | **Copilot:** no final plan captured; last reply:  |
| Code review by an agent of the same harness | `code_review` | native review in `plan_mode()` (`/code-review`, `review/start`, `/review`) → findings | ❌ | ⚠️ | ❌ | ✅ | **Claude:** review Failed: Some("The reviewer did not return its findings. Open the review to see its reply, or retry it.")<br>**Codex:** the review ran but missed the planted bug (`a - b` in add)<br>**Copilot:** no final plan captured; last reply:  |
| Run a project automation now | `automation` | `AUTOMATION_INSTRUCTIONS` → `Sender::Automation`, Girard tools | ✅ | ✅ | ✅ | ✅ |  |
| An automation without a project has Girard's tools | `automation_no_project` | `girard` MCP server for every non-review session; project-only tools hidden (`LocalServer` session scope) | ✅ | ✅ | ✅ | ✅ |  |

<!-- harness-live:end -->

## What the run found

The table is the simulated run of 2026-12-12 (`scripts/harness-sim.sh`, one
harness after another) in a Linux container. It used Claude Code 2.1.345,
Codex 0.175.0 and Copilot CLI 1.0.125 (mise installs the latest of each), all
on `claude-haiku-4.5` served by the scripted model. The model
stands in for Copilot's Claude models:

- **Claude Code** sends Messages through Girard's gateway.
- **Codex** sends Responses through the gateway, which translates them to
  Messages. That is the route `GIRARD_LIVE_CODEX_PROVIDER=copilot` takes to
  Copilot's Haiku.
- **Copilot CLI** reaches the fake through the gateway on Chat Completions
  (BYOK), in place of its own sign-in.

The MCP secret scenarios ran with GNOME Keyring and the browser under
`xvfb-run`. The findings below come from the first simulated run
(2026-10-30, Claude Code 2.1.312, Codex 0.165.0, Copilot CLI 1.0.105), where
two full runs agreed on 124 of 126 cells. Since then:

- **Codex 0.167 refused every turn behind the gateway** until Girard set the
  global `model_provider` (see Codex below). Re-run on 2026-11-10, its column
  matches 0.165's (23 ✅, 2 ⚠️, 17 ❌) in all but two rows: `question` went
  from ❌ to ✅ and `code_review` from ✅ to ⚠️, hence 23 ✅, 3 ⚠️, 16 ❌. The
  16 ❌ are the 15 rows without MCP tools or subagents and `todos` (see Codex
  below).
- **Codex has MCP tools and subagents behind the gateway** since 2026-11-28
  (see Codex below). Re-run that day, its column is 37 ✅, 3 ⚠️, 2 ❌: the 15
  rows went to ✅, `todos` is still ❌, and `model_switch` went from ✅ to ❌.
  The switch restarts Codex, and the next turn is refused with "Failed to
  start Codex: Codex is still ending" (`session/lifecycle.rs`). It fails the
  same way without the gateway change, so it is a separate regression.
- **Codex's to-do list, `apply_patch` and Stop** work since 2026-12-12 (see
  Codex below). Its column is 39 ✅, 2 ⚠️, 1 ❌ on 0.175: `todos` and
  `interrupt_mid` went to ✅, and only `model_switch` still fails.
- **Copilot CLI's** `mcp_startup_failure`, `interrupt_early` and
  `effort_switch` were fixed, `question` passes through Girard's `ask_user`
  tool (see Copilot CLI below), and `todos` passes since 1.0.107.
- **Copilot CLI shows MCP tools by name** since 2026-12-12, and their servers
  can be trusted (see Copilot CLI below). Re-run that day, its column is 36 ✅,
  2 ⚠️, 3 ❌: the 7 rows that lost their tool's name and `mcp_trust` went to ✅.
  Two other rows went to ❌ since 1.0.107. Girard without that change fails
  them too, so they are separate:
  - `subagents` (⚠️ before): a flaw in the scripted model. It fills the `task`
    tool's `agent_type` with `x`, which Copilot now refuses ("Unknown
    agent_type: x").
  - `ticket_flow` (✅ before): the planning session never gets its first
    message. Without the change it passed once in three runs. The cause isn't
    known. `code_review` stops at the same point.
- **`code_review` doesn't pass on any harness:** the scripted model doesn't
  answer the native reviews (`/code-review`, `review/start`, `/review`).
  Claude Code's and Copilot CLI's reviews fail (❌). Codex's review finishes,
  but without the scripted reply it misses the planted bug (⚠️).
- **Claude Code 2.1.345 broke two rows** (2026-12-12). They fail the same way
  on v0.1.47, so the Codex changes of that day didn't cause them:
  - `model_switch`: the same "is still ending" as Codex (see the fix plan).
  - `skills_index`: the scripted model answers without reading the skill. Not
    looked into: it may be the script or the CLI.
- **Claude Code 2.1.319** refuses Auto on Haiku 4.5 (⚠️ `modes`). It also
  passes a message steered into a running turn inside the next tool result,
  which the scripted model now reads (✅ `steer`).

What a simulated run can't show: how a real model reads the prompts. It also
didn't exercise:

- Copilot CLI on its own sign-in, with its own catalog, efforts and API.
- Codex on ChatGPT.
- Errors from the real Copilot API and the gateway's repairs for them.

### Girard's harness

Girard's own harness ([`girard-harness.md`](girard-harness.md)) runs inside the app and
reaches the dev provider in process, through the gateway's client. The simulated run
of 2026-12-10 (`GIRARD_LIVE_HARNESSES=girard`) passes all 43 scenarios. Its first run
found five problems, fixed the same day:

- **`interrupt_early`** (⚠️): a Stop pressed before the turn began was lost, because
  the turn's cancel token was made when the turn started. It is now made when the turn
  is asked for.
- **`plan_approve`** (❌): once a plan was approved mid-turn, the tool list dropped
  `ExitPlanMode`, and the scripted model wrote its plan again rather than carrying it
  out. The tool is now offered in every mode, as Claude Code does, which also keeps the
  prompt cache across the switch.
- **`code_review`** (❌): reviews read findings only from Claude Code's `ReportFindings`.
  They now read Girard's harness's too, and the scripted model answers its review
  prompt.
- **`token_tally`** (⚠️): the tally read `~/.girard` rather than Girard's data folder.
- **`background_shell`** and **`effort_switch_gateway`**: the scenarios now run on the
  in-process route.

### Codex

Codex ran behind Girard's gateway, so several results are **gateway-specific**.
Each item below says which route it applies to.

- **Codex 0.167 checks a thread's provider** (fixed 2026-11-10; ❌ in 38
  rows on 2026-11-08). `turn/start` and `thread/resume` refuse a thread whose
  `modelProvider` isn't the global `model_provider`: "This chat uses girard,
  but your current provider is openai. Switch to girard to continue." Girard
  named its provider only in `thread/start`. It now also passes
  `-c model_provider=…` (`codex_harness/src/launch.rs`), on ChatGPT too, where
  a `model_provider` in the user's config.toml would trip the same check.
  Girard's ChatGPT sessions always named `openai`, so such a setting never
  applied to them; Girard now logs it when it's there. A thread also stays on
  the provider it started on, so after a switch between ChatGPT and an
  endpoint Girard continues the conversation in a `thread/fork` on the new
  one (`codex_harness/src/driver.rs`, checked on the real CLI). The items
  below were found on 0.165, and the 2026-11-10 run on 0.167 agrees.

- **No MCP tools and no subagents behind the gateway** (gateway-specific;
  fixed 2026-11-28, ❌ in 15 rows before). Codex 0.165 sends each MCP
  server's tools, and its multi-agent tools, as one Responses tool of type
  `namespace` (`mcp__girard`, `multi_agent_v1`). The gateway kept only
  `function`, `custom`, `local_shell` and `web_search` tools, so the agent
  had none of Girard's tools, no browser, none of the user's MCP servers and
  no subagents. The gateway now offers each namespace's functions upstream
  as `<namespace>__<name>` (`mcp__girard__list_tickets`,
  `multi_agent_v1__spawn_agent`) (`model_gateway/src/wire.rs`,
  `namespaced_name`). Characters the APIs don't allow in a name become `_`.
  A name past 64 characters, or one another tool already has, is cut and
  ends in a hash. Each namespace's description (an MCP server's
  instructions) goes into the system prompt, naming its tools. Calls go back
  to Codex as `function_call`s with `namespace` and the tool's own name,
  which is what Codex expects (`model_gateway/src/wire/responses.rs`,
  `tool_item`). Calls Codex replays, and a `tool_choice`, with a `namespace`
  get the flat name again. The rows from
  `girard_tools_trusted` to `automation_no_project` pass, `tool_gating`
  included, which now really checks the switched-off group.
  - **Web search:** Codex's native web search is off on gateway routes
    (`web_search="disabled"`, `codex_harness/src/launch.rs`). Behind the
    gateway, Codex now searches with Girard's `web_search`.
- **Question card outside plan mode** (any route; fixed). On 0.165
  `request_user_input` answered "unavailable in Default mode", because Codex's
  `default_mode_request_user_input` feature was off. Girard turns it on since
  2026-11-09 (`codex_harness/src/launch.rs`), and `question` passes on 0.167
  (2026-11-10) and 0.175 (2026-12-12).
- **No to-do list** (any route; fixed 2026-12-12, ❌ before). Codex offers
  `update_plan` only with `tools.update_plan.enabled=true`, whatever the
  model, so ChatGPT sessions had no to-do list either. (The first run blamed
  the missing model metadata below.) Girard turns it on for every session
  (`codex_harness/src/launch.rs`).
- **No `apply_patch` on gateway models** (gateway-specific; fixed
  2026-12-12). Codex has no metadata for models such as `claude-haiku-4.5`
  ("Defaulting to fallback metadata"). Its fallback has no `apply_patch`, so
  edits went through the shell, and it assumes a 272K context window, so
  Codex compacted too late for a 200K model. Girard now describes these
  models in a `model_catalog_json` (`codex_harness/src/catalog.rs`): the
  context window and efforts the provider reports, with `apply_patch` on.
  - The catalog replaces the one bundled with Codex, so sessions on models
    Codex bundles get none, and a switch between the two kinds restarts
    Codex. Girard asks the CLI which those are (`codex debug models
    --bundled`, `codex_harness/src/bundled.rs`); for a container's CLI it
    assumes 0.175's list. OpenAI models missing from it (`o3`, `gpt-4.1`,
    `gpt-5-mini`) are described like any other.
  - OpenAI's models before GPT-5 don't take freeform tools, which
    `apply_patch` is. They get it only where the gateway translates it to a
    function, not on an upstream that speaks Responses.
  - Each process has a catalog file of its own in `~/.girard/run`, removed
    when the process ends. Codex reads it again for every thread.
  - Plan mode: the sandbox refuses a shell write outright, but `apply_patch`
    asks. Girard declines it there without a card
    (`codex_harness/src/permissions.rs`), so `plan_refuses_writes` passes.
- **A command outlived Stop** (any route; fixed 2026-12-12, ⚠️
  `interrupt_mid` before). Codex keeps an interrupted turn's commands running
  on purpose, as background terminals. When the user stops a turn, Girard
  ends the commands that turn started with
  `thread/backgroundTerminals/list` and `/terminate`
  (`codex_harness/src/commands.rs`). Commands of earlier turns, such as a dev
  server, keep running, and so do those of a subagent another agent
  interrupts.
- **Sandbox escalation shows the permission card.** In `read-only` mode the
  sandbox refuses the write. Codex's instructions have the model retry with
  `sandbox_permissions: "require_escalated"`, and that retry raises Girard's
  card. `perm_allow`, `perm_deny` and `perm_always` pass this way.
  `plan_refuses_writes` passes because the plan-mode sandbox refused the
  shell write with no card. The scripted model doesn't escalate a refused
  write in plan mode; a real one might, and then the card would ask.
- **Confirmed fixes from earlier tickets:**
  - `plan_approve`: approving the plan starts the implementation.
  - `interrupt_early`: a Stop before `turn/started` is kept and sent.
  - `mcp_startup_failure`: from Codex's startup status.
  - `steer`: `turn/steer`.
  - `effort_switch` and `effort_switch_gateway` (gateway-specific): Codex
    restarts to change effort behind the gateway. Its gateway process
    carries `x-girard-explicit-effort`, and Sonnet's effort reaches the
    upstream as `thinking`.
  - `context_usage` gives a total only, as predicted.

### Copilot CLI

- **MCP tools keep their names** (fixed 2026-12-12; ❌ in 7 rows before).
  Copilot titles an MCP call `<server>-<tool>` (for example
  `girard-list_tickets`) and takes its ACP kind from the tool's annotations:
  `read`, `search`, `edit` or `execute`. Girard mapped those kinds to `Read`,
  `Grep`, `Edit` and `Bash`, so the chat showed "Read" with empty input for
  `list_tickets`. A title of that one-word form now stays as it is, unless it
  repeats an argument, as a shell call's title does (`is_mcp_tool` in
  `copilot_harness/src/items.rs`). This covers Copilot's built-in
  `github-mcp-server` and the servers in the user's own Copilot configuration
  too.
- **MCP servers can be trusted** (`mcp_trust`; ❌ before 2026-12-12). ACP's
  permission request has only the tool's own name or display title, and kind
  `other`. Girard takes the full name, and from it the server, from the
  `tool_call` with the same id. A trusted server's tools run without asking,
  so Girard names the server only when it is certain (`server_of`): not when
  the keys of two servers fit, nor when the rest of the name has a `-` and
  isn't the tool's own name, as it may then belong to a server Girard doesn't
  know. Such a tool asks, with Always allow for that tool only.
- **The to-do list arrives over ACP** (✅ `todos`; ❌ on 1.0.105, which sent
  one empty `plan` update). Driven directly, 1.0.124 sends a `plan` update with
  every row after each insert, status change and delete in the `todos` table,
  also after `session/load`. `done` arrives as `completed` and `blocked` as
  `pending`. Girard needs no reading of `session.db`.
- **Predictions that turned out better than expected:**
  - `modes` ✅ (⚠️ was predicted).
  - `attach_image` ✅: the picture arrives inline (⚠️ was predicted).
  - `subagents` ⚠️ rather than ❌: the findings reach the chat, only not
    nested.
  - `mcp_stdio_secret` ✅ (⚠️ was predicted). The scenario checks command
    lines only, and the plaintext MCP file is still written (see "Keep MCP
    secrets out of harness processes").
- **Predictions that held:** `context_usage` ⚠️ and `steer` ⚠️ (interrupt
  and resend). `mcp_trust` ❌ held until 2026-12-12.
- **Fixed since the first run:**
  - `mcp_startup_failure`: Copilot 1.0.105 says nothing about a stdio
    server whose command doesn't exist: no log line at any level, nothing on
    stderr or in the session. As it starts Copilot, Girard now checks off
    the UI thread that each stdio command resolves (an absolute path that
    exists, or a name on the PATH the harness or server gets) and reports
    the others. Claude Code and Codex report these themselves
    (`HarnessSpec::reports_missing_mcp_commands`). The log watcher stays
    for servers that fail later.
  - `interrupt_early`: Girard's bug, not Copilot's. Copilot ends the turn at
    once for a `session/cancel` sent any time after `session/prompt`, even
    before the model request goes out, and ignores one sent before the
    prompt, as ACP intends. The driver sent the prompt from a spawned task
    but the cancel at once, so a Stop pressed while the CLI was starting got
    there first. Requests are now written when they're made
    (`RpcClient::start_request`).
  - `effort_switch` (BYOK): Copilot refuses `--reasoning-effort` only
    together with `--model`, which it checks against its own catalog. That
    catalog is empty on a custom endpoint (`models.list` returns none), so
    every model was refused. On an endpoint Girard now gives the model only
    through `COPILOT_MODEL`; the effort is accepted, on resumed sessions
    too, and reaches the endpoint as `reasoning_effort`. Should Copilot still
    refuse an effort when the session opens, Girard sets effort back to
    Default and sends the message again. From then on it starts that
    harness, provider and model with no effort, not even the model's
    default, until the user picks one (`SessionRecord::no_effort`).
    `effort_switch_gateway` is skipped: Copilot's only gateway route is
    Bedrock.
- **Confirmed fixes from earlier tickets:**
  - `slash_clear`: a new ACP session.
  - `token_tally`: from `session.usage_record`.
  - `plan_approve` and `plan_reject`: `<proposed_plan>` cards.
  - `skills_index`, `perm_always`, `browser` and both MCP secret scenarios
    pass.
- **Also fixed:** `question` ✅ (re-run on 2026-11-08 with CLI
  1.0.107). Copilot's ACP still has no question request, so Copilot sessions
  get Girard's own `ask_user` tool (`girard-ask_user` to the model). It shows
  the question card and returns the answer as the tool result. Copilot
  honours the girard server's `timeout` (one hour) over its 60 s default: an
  answer given after 75 s still reached the agent.
- **Autopilot:** in autopilot, Copilot keeps asking the model to call
  `task_complete` until it does. The scripted model does, as a real one would.

### Claude Code, simulated against the live run

In the first simulated run (Claude Code 2.1.312), every Claude Code cell
matched the earlier live run on Haiku 4.5 except two, which shows how far the
simulation can be trusted. The 2026-11-08 run on 2.1.319 differs as listed
under "What the run found" (`code_review`, `modes`).

- **`code_review` ✅ (live ⚠️).** The scripted reviewer always catches the
  planted `a - b`. Haiku did in one live run and missed it in the next. The
  mechanism worked; the live ⚠️ was about the model. Both results predate
  the switch to each harness's native review (`/code-review`, `review/start`,
  `/review`), which the scripted model doesn't answer yet.
- **`web_search` ⏸ (live ✅).** In the second run DuckDuckGo refused this
  machine's searches (its bot check), so the scenario now records a refused
  search as skipped. It passed in the first simulated run.

The two cells the live run couldn't reach now ran: `effort_switch_gateway` ✅
(the explicit-effort header behind the gateway) and `mcp_trust` ✅. In the
first simulated run `interrupt_mid` was once ⚠️ (Girard killed Claude Code
3.3 s after Stop); it passed in every run after.

The earlier live findings still hold:

- **Plan mode asks rather than refuses** (⚠️ `plan_refuses_writes`). Asked to
  write a file in plan mode, Claude Code requests permission for `Write`, and
  Girard shows an ordinary card. One click on Allow changes the worktree
  before the plan is approved, ticket planning included. Copilot blocks the
  write in plan mode ("Plan mode does not permit changes"). Codex's sandbox
  refused the scripted model's shell write without a card.
- **Auto mode** is offered only on models that have it (`supportsAutoMode`
  from `initialize`), and Manual is the default otherwise (✅ `modes`).
- **Steering** goes in through stream-json with priority `next`, and the
  steered turn ends once (✅ `steer`).
- **Background subagents' results** arrive after the turn has ended, with
  the subagent's calls nested (✅ `subagents`).
- **Background work keeps the session working.** Claude Code reports the
  background tasks it runs (shell commands, subagents, monitors) in
  `system/background_tasks_changed`; Girard shows the session working while
  any run (a failed turn still shows its error), though messages still go
  out at once. When one finishes, Claude Code sends `task_notification`
  (shown as a notice) and begins a turn on its own, opened like every turn
  by a `system/init`: the harness reports it as `Event::TurnStarted`, so it
  counts, steers and ends like a sent message's turn. A message sent as that
  turn begins carries a `uuid`, so the turn's result doesn't end it.
  `TurnFinished` waits until the background work has ended too, which is
  what autopilot, reviews and automations wait for. Merges, ticket moves and
  project settings only wait for the turn, so a dev server left running
  doesn't hold them. Stop between turns sends `stop_task` for each task (or
  stops the turn about to begin on the last one); a stopped task gets no
  turn, so the session's work ends with the task.
- **Stop and leftover commands:** a command doesn't outlive Stop on Claude
  Code 2.1.312 (✅ `interrupt_mid`). If the turn doesn't end within
  `STOP_GRACE`, Girard ends the CLI and its process group.

### Scenarios that failed for the test's own reasons

These were fixed in the suite, not in Girard:

- **`perm_always`** ran a second, different command and called it "the same".
  Claude Code's Always allow covers similar commands (a prefix rule). Codex's
  `acceptForSession`, Copilot's allow-always and Girard's own allow list
  (`allow_key`) cover only that command. The scenario now repeats the same
  command and counts both runs.
- **`steer`** took an interrupted turn for an error result, but a cancelled
  Copilot turn isn't one. It now counts turns: steered into the running turn,
  the message ends one.
- **Restarts:** after a restart Girard holds the next message until the old
  process has ended (`hold_until_ended`). The rig took the session for idle
  meanwhile and read the old reply, which failed `resume`, `model_switch` and
  `effort_switch` on Copilot, and `resume`, both effort switches and
  `mcp_trust` on Codex (2026-12-12). It now waits for held messages.
- **`browser`:** the embedded browser starts once per process
  (`gpui_web::init`), so only the first browser scenario of a run could pass,
  and a retry never could. `harness-sim.sh` runs it once per harness, a later
  rig records it as skipped, and a retry that can't run keeps the first
  failure.
- **`web_search`:** a search engine's refusal is the network, so it's
  recorded as skipped.
- **The keyring:** unlocking a keyring made earlier with another password
  waits for a GUI prompt, so the simulation uses a keyring of its own.

## Fix plan

| P | Problem | Harness | Root cause | Fix | Scenarios that turn ✅ |
|---|---|---|---|---|---|
| P1 | No MCP tools (Girard's, the browser's, the user's) and no subagents behind the gateway | Codex (gateway routes) | Responses `namespace` tools are dropped (`model_gateway/src/wire/responses.rs`, `tool_of`) | Done (2026-11-28): each namespace is flattened into function tools (`<namespace>__<name>`), remembered in `ClientContext`, and calls go back as `function_call`s with `namespace` | the 15 Codex rows from `girard_tools_trusted` to `automation_no_project` |
| P1 | Switching the model loses the next turn | Codex (seen behind the gateway, 2026-11-28), Claude Code (2.1.345, 2026-12-12) | The switch restarts the CLI, and the next turn is refused while the old process is still ending: "Failed to start Codex: Codex is still ending" (`session/lifecycle.rs`) | Hold the turn until the old process has ended, as `hold_until_ended` does for queued messages | `model_switch` (Codex, Claude) |
| P1 | Girard's read-only tools show as Read or Grep, with their names lost | Copilot | ACP kinds `read`/`search` were mapped to Claude's tool names for MCP tools too | Done (2026-12-12): MCP tools keep their title (`copilot_harness/src/items.rs`) | `girard_tools_trusted`, `intercom`, `tickets`, `web_search`, `skills_tools`, `wakeups`, `automation` (Copilot) |
| P2 | No question card outside plan mode | Codex | `request_user_input` needs the `default_mode_request_user_input` feature, which Girard didn't enable | Done (2026-11-09): turned on at launch; passes on 0.175 | `question` (Codex) |
| P2 | No to-do list | Copilot | The ACP `plan` update was empty (CLI 1.0.105) | Fixed upstream (passes since 1.0.107, checked on 1.0.124) | `todos` (Copilot) |
| P2 | No to-do list; no `apply_patch` on gateway models | Codex (`apply_patch`: gateway routes) | `update_plan` is off unless `tools.update_plan` turns it on; no model metadata for gateway models | Done (2026-12-12): the tool is turned on at launch, and `model_catalog_json` describes gateway models | `todos` (Codex) |
| P2 | Plan mode can change files with one click | Claude Code (Codex if the model escalates) | Claude Code asks via `can_use_tool` in plan mode rather than refusing edits; Copilot blocks them, Codex's sandbox refuses unescalated writes | Deny file-changing requests automatically in plan mode, ticket planning especially | `plan_refuses_writes` (Claude) |
| P2 | A shell command outlives Stop | Codex | Unified exec keeps the process after `turn/interrupt` | Done (2026-12-12): the turn's commands are ended with `thread/backgroundTerminals/terminate` | `interrupt_mid` (Codex) |
| P2 | Secrets access | Copilot | MCP secrets go in plain text to a private file until the session opens (`copilot_harness/src/launch.rs`) | Env references or a launcher; extend `mcp_stdio_secret` to look for the file | `mcp_stdio_secret` (Copilot, once extended) |
| — | Context totals without a breakdown; subagent calls not nested | Codex, Copilot | Their protocols carry neither (Codex: no breakdown; Copilot ACP: no parent on tool calls) | Upstream | — |

Fixed earlier and confirmed by the simulated run:

- Codex starts the implementation when a plan is approved, keeps an early
  Stop until `turn/started`, reports MCP startup failures, and restarts to
  send an explicit effort behind the gateway.
- Codex approves skill reads inside `read_dirs`.
- Claude Code offers Auto only on models that have it, and steers through
  stream-json.
- Copilot clears with a new ACP session, and its token use comes from
  `session.usage_record` with per-turn footers.
- Copilot's stdio MCP servers whose command is missing are reported, its
  early Stop reaches it after the prompt, and an endpoint's effort reaches
  the endpoint (see "Fixed since the first run" under Copilot CLI). In one
  of six `interrupt_early` runs on 1.0.107 (2026-11-09), Copilot still
  didn't end the turn within `STOP_GRACE`: it hadn't asked the model yet,
  and Girard's cancel came after the prompt. Driven directly, it ended
  every such turn at once (16 tries), so the cause is unknown.
- In Progress keeps the skills index.

Not confirmed:

- Copilot's MCP failure log (see above): it reports servers that fail
  later, which no scenario makes happen.
- Codex's subagent nesting, which can't run until its tools get through the
  gateway.

## Upstream issues (drafts)

Ready to file with each CLI's maintainers. Girard works around the first two.

**Copilot CLI: ACP has no way to clear or reset a session** (CLI 1.0.105,
`copilot --acp --stdio`). The TUI has `/clear` and `/new`, but ACP's
`available_commands_update` lists neither, and a `session/prompt` of
`/clear` goes to the model as text. The session's title becomes "/clear"
and the history stays. Expected: `clear` among the ACP commands, or a
`session/clear` request. Girard starts a new session with `session/new`
instead, which loses whatever the CLI keeps per session.

**Copilot CLI: `session/prompt`'s `usage` is the session's running total.**
Two one-call prompts on one session report `inputTokens` 1234, then 2468.
Nothing documents whether the `usage` of an ACP `session/prompt` response is
per prompt or cumulative, and in a new process after `session/load` it
starts from zero again. Expected: the prompt's own usage, or a documented
running total. Girard now reports the growth.

**Copilot CLI: ACP tool calls don't say which agent made them.** The
session's own events record subagents (`subagent.started`, and `agentId` and
`parentToolCallId` on events in `events.jsonl`). The ACP `tool_call` and
`tool_call_update` messages have no field for the agent or the spawning call.
The simulated run confirmed it: a subagent's calls arrive with no parent.
Expected: the spawning call's `toolCallId` on each of a subagent's tool
calls, for example in `_meta`. Without it, a client can't nest them.

**Codex: a command keeps running after `turn/interrupt`.** Already reported
as [openai/codex#42717](https://github.com/openai/codex/issues/42717) and
[#64751](https://github.com/openai/codex/issues/64751), both open on
2026-12-12, so there is nothing to file. It is the CLI's intended behaviour
(its test `unified_exec_interrupt_preserves_long_running_session`), and
Girard ends the commands itself.

**Claude Code: `supportsAutoMode` covers only the model.** The `initialize`
response sets `supportsAutoMode` per model. Auto can still be refused when
settings disable it or the plan doesn't include it ("auto mode is
unavailable for your plan"), and that is only discovered when a session
starts or switches. Expected: the availability for this account, for
example the `autoModeAvailable` and `autoModeUnavailableReason` the CLI
already computes, in the `initialize` response.

These are To Do tickets, each naming the scenarios that must pass afterwards:

- "Gateway: carry Codex's namespace tools (MCP servers, subagents)" (done
  2026-11-28)
- "Copilot CLI: Girard's tools show as Read or Grep, and the to-do list stays
  empty" (done 2026-12-12)
- "Codex: question cards outside plan mode, tools on gateway models, commands
  that outlive Stop" (done 2026-12-12)
- "Plan mode: don't let one click change files" (Claude Code; Copilot blocks
  such writes, and Codex's sandbox refused them in the simulated run)
- "Keep MCP secrets out of harness processes", for Copilot's plaintext MCP
  file
