# Codebase review and restructuring

Reviewed 2026-10-08. Coverage spans all nine workspace crates of the time (eleven now), their tests/examples,
application modules, development scripts, manifests, and existing validation docs.
Depth is concentrated on lifecycle/state transitions, large functions, duplicated
protocol handling, and persistence boundaries. This is not a claim that every
possible defect has been eliminated.

## Results

The restructuring preserves public harness/gateway entry points, persisted JSON
formats, UI interactions, and wire protocols. No dependencies or migrations were
added. Module moves were checked with the existing suite before behavioral fixes.
Tests/preview fixtures are now separate from the main production orchestration.

### Confirmed bugs and fixes

| Priority | Finding and trigger | Expected behavior and impact | Resolution / evidence |
| --- | --- | --- | --- |
| P1 | Messages request repairs were cached globally by model name. Two providers exposing the same model, provider replacement, or a late response from a replaced provider shared those repairs. | A provider accepting a parameter must receive it even if another provider rejected it. Previously, parameters could silently disappear. | **Implemented.** Each upstream registration owns its model repair cache; requests retain that registration through an `Arc`. Replacement/removal separates old in-flight repairs from new registrations. Three loopback HTTP regressions failed before the fix and pass afterward. See [registration ownership](../../crates/model_gateway/src/server.rs), [request preparation](../../crates/model_gateway/src/server/prepare.rs), and [tests](../../crates/model_gateway/src/server/tests.rs). |
| P1 | `RpcClient::request` inserted a new pending request after the stdout reader had already drained the map on child exit. The failed outbound send was ignored. | Calls after process exit must fail promptly. Previously, the receiver waited indefinitely and could strand a harness operation. | **Implemented.** A closed flag and pending requests share one lock; reader closure, writer failure, and failed enqueue close pending requests. The bounded post-exit regression timed out before the fix and passes afterward. See [RPC transport](../../crates/agent_core/src/rpc.rs). |
| P2 | Both streaming translators decoded individual network chunks with `from_utf8_lossy`. A chunk ending inside a multibyte character corrupted otherwise valid Unicode. | Streaming text and tool JSON must preserve bytes across HTTP chunk boundaries. | **Implemented.** Shared byte-oriented line framing decodes only completed lines. The integration regression failed before the fix and passes for both APIs afterward; framing tests cover every byte split and CRLF. See [framer](../../crates/agent_core/src/sse.rs) and [translator regressions](../../crates/model_gateway/src/wire/tests.rs). |
| P1 | RPC trace logging recorded complete outbound/inbound JSON lines. ACP setup can include MCP environment/header secrets in those payloads. | Enabling RPC trace diagnostics should not itself dump those credentials or conversation payloads. | **Implemented, verified by inspection.** Wire trace events now contain direction and byte count, not raw payloads. The Claude adapter likewise omits raw protocol payloads from trace/unparsed-message diagnostics. This is not a general redaction guarantee for child stderr, which remains diagnostic output. See [RPC transport](../../crates/agent_core/src/rpc.rs) and [Claude process handling](../../crates/claude_harness/src/process.rs). |

### Structural findings implemented

- **P2 — Workspace combined recovery, project management, agent integration,
  composer commands, selection, and rendering.** Recovery is a pure initialization
  module; the root composes entities and subscriptions. Separate modules own
  projects, persistent-agent integration, selection, composer dispatch/completion,
  sidebar, usage, main view, and pickers. Ticket collections, board caches,
  ordering, and operation guards are grouped in `WorkflowState`, owned by Kanban.
- **P2 — Kanban UI mixed presentation with mutations and asynchronous completion.**
  Activity/board composition remain in the facade, with separate deletion,
  navigation, transition eligibility, operation execution/completion, and ordering
  modules. Live action checks and persisted retry checkpoints are retained.
  Ticket types/storage, deletion, Git workflow, and migration are separate. Merge
  is now a coordinator over commit, integrate, push, Orchestrator update, and cleanup.
- **P2 — Session event handling obscured lifecycle invariants.** Process lifecycle,
  queue/steering, decisions, and events are separate modules. The dispatcher calls
  focused handlers for initialization, mode changes, completed messages, tools,
  permissions, reset, results, and exit. Streaming text/thinking share an append
  helper. Existing early returns, save points, notifications, and event ordering
  are retained. A characterization test covers interleaved deltas, final-message
  replacement, hidden nested prose, and visible nested tool results.
- **P2 — Persistent-agent orchestration owned unrelated file/icon/Git concerns.**
  Registry persistence, repository files/snapshots/validation, icon processing,
  synchronization, and preview fixtures are separate. The shared Git runner now
  lives in the application's `git` module; Kanban no longer depends on agent
  registration merely to execute Git.
- **P2 — Large harness adapters mixed launch setup, process handles, drivers,
  permissions, and protocol parsing.** Codex and Copilot now expose small facades
  over those modules. Codex launch setup is a separate function. Existing shared
  `agent_core` transport, tool lookup, MCP types, and event vocabulary remain the
  common boundary; protocol-specific approval/resume behavior stays explicit.
- **P2 — Gateway routing mixed repair rules and transport mechanics.** Request
  preparation/model resolution, forwarding/relay, repair rules, and tests are
  separated. Responses translation separates input conversion, output assembly,
  and stream state. Shared SSE framing removes genuine duplication; different
  API retry/error envelopes and repair-learning policies remain explicit.
- **P3 — Rendering and settings files obscured their own responsibilities.**
  Chat plan/tool rows and merge disclosures are separate renderers; endpoint forms,
  provider rows, and harness rows are separate settings modules. Test/preview
  modules were extracted. The pre-existing Claude test-placement Clippy warning
  is also resolved.

### Size measurements

Physical line counts include comments and blank lines. “Before production” ends
at the first trailing test/preview section in these original files. “Before tests”
includes those fixtures. The final facade sizes exclude their extracted children:
this measures navigation/responsibility reduction, **not code deleted**.

| Original file | Before production | Before tests/fixtures | Before total | Final facade |
| --- | ---: | ---: | ---: | ---: |
| `girard/workspace.rs` | 3,180 | 363 | 3,543 | 471 |
| `girard/kanban_ui.rs` | 1,449 | 903 | 2,352 | 430 |
| `girard/session.rs` | 1,545 | 689 | 2,234 | 490 |
| `girard/agents.rs` | 773 | 446 | 1,219 | 345 |
| `girard/kanban.rs` | 636 | 519 | 1,155 | 197 |
| `girard/chat.rs` | 823 | 377 | 1,200 | 591 |
| `girard/settings_dialog.rs` | 907 | 0 | 907 | 167 |
| `codex_harness/lib.rs` | 944 | 265 | 1,209 | 226 |
| `copilot_harness/lib.rs` | 733 | 130 | 863 | 156 |
| `copilot_proxy/server.rs` | 887 | 178 | 1,065 | 423 |
| `copilot_proxy/responses.rs` | 708 | 141 | 849 | 165 |

Paths in this table are relative to each crate's `src` directory.

| Function | Before | After |
| --- | ---: | ---: |
| `Workspace::new` | 203 | 117 |
| `Session::handle_event` | 399 | 77 |
| `kanban::merge` | 160 | 26 |
| `chat::render_item` | 475 | 321 |
| `CodexHarness::spawn` | 70 | 37 |

The remaining long declarative render functions have fewer lifecycle concerns;
no arbitrary line-count ceiling or generic utility framework was introduced.

## Coverage and retained boundaries

| Reviewed area | Result |
| --- | --- |
| `agent_core` | Routing, events, effort intersection, MCP secret naming, tool lookup, and RPC transport inspected; RPC shutdown fixed. Existing shared abstractions retained. |
| `claude_harness` | Launch settings/environment, control requests, event parser, effort and MCP tests inspected. Existing process/parser/harness separation retained; test placement cleaned up. |
| `codex_harness` | Account/model discovery, launch, driver, thread clearing/resume, effort, permissions/questions/plans, and item translation inspected and reorganized. |
| `copilot_harness` | ACP launch/initialization, modes, commands, permissions, streamed tools/images, MCP capability handling, and model metadata inspected and reorganized. |
| `copilot_proxy` | Registration/authentication, model selection, forwarding, repairs, Messages/Responses/Chat translation, streaming, and error paths inspected. Registration isolation and Unicode handling fixed. |
| `copilot_auth` | Device polling, token refresh mutex, model parsing, keychain adapter, and examples inspected. Small modules retained; no live sign-in performed. |
| `providers` | Route binding, endpoint registry, provider connection/login/logout, usage parsers, capability mapping, and price/log tallying inspected. Provider-specific billing/capability rules remain separate. |
| `secrets` | Platform entry creation, fallback selection, read/save/delete semantics inspected. Real keychain regression remains opt-in; platform fallback behavior was not exercised here. |
| `girard`: execution/workflow | Startup recovery, project ownership, agent sync/editing, session queue/decisions, plan gating, Kanban ordering/deletion/merge/retry, and persistence inspected; reorganized as described above. |
| `girard`: presentation/settings | Chat, board virtualization/dragging, questions, composer commands, provider/agent/MCP/ticket forms, usage panel, Markdown/assets/design, clone dialog, runtime/HTTP/main entry points inspected. Existing visual behavior and focused modules retained. |
| Tests and examples | Existing harness fixtures, Git repositories, UI previews, persistence tests, and examples compiled; external-service examples were not executed. |
| Build/scripts/docs | Workspace/crate manifests, lockfile usage, `mise.toml`, Windows build script, shell packaging/icon/install scripts, fake upstream, README and Kanban validation procedure inspected. Shell/Python syntax checked; packaging/install actions not executed. |

## Follow-ups and uncertainties

These are explicit follow-up recommendations, not additional verified fixes or
claims of reproduced user failures.

| Priority / status | Evidence and risk | Recommended follow-up |
| --- | --- | --- |
| P2 / **Unconfirmed runtime impact** | [ProviderHub endpoint mutations](../../crates/girard/src/provider_hub.rs) call [registry mutations](../../crates/providers/src/registry.rs) synchronously, including keychain calls. The secrets API explicitly warns that unlocking can block. | Inject a slow/unlocking keychain backend, reproduce the UI stall, and move endpoint mutations to background tasks with saving/error state, following the existing MCP settings pattern. |
| P2 / **Deferred design work** | [Endpoint registry](../../crates/providers/src/registry.rs) changes in-memory configuration and keychain state before the configuration file save completes. Partial failure can leave those stores inconsistent. | Add fault-injection tests for each persistence step; design rollback/retry across keychain and JSON storage together rather than treating this as a mechanical extraction. |
| P2 / **Unconfirmed concurrent failure** | [Atomic application writes](../../crates/girard/src/store/json.rs) and endpoint registry writes use deterministic `.json.tmp` names. Atomic rename alone does not serialize two writers to the same destination. | Reproduce concurrent writes with a controlled test, then choose unique temporary files plus ownership/serialization guarantees. Preserve platform-specific replacement behavior. |
| P2 / **Unconfirmed operational impact** | [RPC requests](../../crates/agent_core/src/rpc.rs) now fail on closure, but cancellation of an individual waiting future does not immediately remove its pending entry. A live, silent child can retain it until response/exit. | Add a cancellable-request guard and a cancellation/late-response test before adding transport-wide deadlines; timeout policy belongs to callers. |
| P2 / **Unconfirmed platform behavior** | [Tool discovery](../../crates/agent_core/src/tools.rs) tests literal command filenames; Windows executable-extension/PATHEXT behavior has no local platform coverage. | Test `.exe` and CLI shim discovery on Windows and implement platform-aware lookup if required. |
| P3 / **Deferred compatibility change** | Cargo warns that all three harnesses build an example named `smoke` into the same output location. | Give examples unique explicit target names and update documented commands in a separate compatibility cleanup; current CLI examples remain unchanged here. |

## Validation

- **Baseline:** workspace tests passed (130 regular tests); formatting passed;
  Clippy completed with the existing Claude test-placement warning. Cargo already
  reported the three `smoke` example output collisions.
- **After module moves:** existing workspace tests passed before bug fixes.
- **Final:** `cargo test --workspace --offline` passed **137 regular tests**;
  seven opt-in tests were ignored by this command. Gateway fixtures use only
  loopback sockets and required running outside the socket-restricted sandbox.
- `cargo clippy --workspace --all-targets --offline` completed without warnings.
  `cargo fmt --all -- --check` and `git diff --check` passed.
- All five native `ui_preview` tests passed: Kanban, persistent agents, effort,
  plan cards, and merge disclosures. The agent preview initially rejected the
  missing isolated data-directory setting; rerunning with
  `GIRARD_DATA_DIR="$PWD/target/agent-ui-test-review"` passed. These checks include
  existing pixel/interaction assertions; they do not constitute live-provider QA.
- Shell scripts passed `bash -n`; the fake upstream passed Python AST parsing.
- No real credentials, paid model calls, remote Git writes, or installation steps
  were used. Real keychain and GitHub integration tests remain unrun. macOS/Windows
  native rendering and packaging were not available on this Linux host.

### Kanban performance

Same-host debug builds, 100-ticket fixture, both themes and 1540/760 widths, with
and without streaming updates; measured using the existing validation procedure.
Concentrated-board p95 CPU frame times were **2.75–4.28 ms before** and
**2.80–3.65 ms after**. The overlapping distributions show no evident regression;
this restructuring does not claim a performance improvement.

A separate distributed-board run passed with p95 **8.07–13.53 ms**, below the
16.7 ms reference CPU frame budget. No same-session pre-change distributed run
was recorded, so this is a post-change observation, not a before/after comparison.

These are headless CPU frame measurements, not compositor latency or end-to-end
frame rate. See [Kanban validation](kanban-validation.md) for fixture details.

## Integration with origin/master

Merged target commit `5cf3bde` during ticket preparation. The size measurements and
performance comparisons above describe the refactoring before this integration.
Upstream's larger controls, layout helpers, ticket keyboard/Enter handling,
background board transitions, Claude Auto default, and completed-ticket branch/chat
cleanup were ported into the extracted modules. Updated upstream UI fixtures were
retained. No product decision conflicts were found.

Post-integration validation: **140 regular workspace tests and all five native UI
previews passed**. Workspace Clippy, formatting, and whitespace checks passed.
The same opt-in external-service/keychain and cross-platform limitations apply.

## Follow-up: generalisation and layering (2026-10-18)

A second pass looked for code fitted to one harness, provider or model,
duplicated infrastructure, and modules that owned other layers' state. Behaviour,
saved file formats, MCP tool names and wire protocols are unchanged except where
noted below.

| Change | Before | After |
| --- | --- | --- |
| Harness facts | Route matrix, effort levels, tool lookup, install hints and the preferred model were separate matches across `agent_core`, the harness crates and the app. | One [`HarnessSpec`](../../crates/agent_core/src/harness_spec.rs) per harness; `route()` is derived from it. A test pins every harness/provider route (fifteen now). |
| Model gateway | `copilot_proxy` served every provider but used Copilot's model type and a `Flavor::Copilot` switch. | Renamed [`gateway`, since renamed `model_gateway`,](../../crates/model_gateway/src/lib.rs): `UpstreamModel`, plus `Upstream` hooks (`request_headers`, `map_model`, `serves_unlisted`). `CopilotUpstream` lives in `providers`; the gateway no longer depends on `copilot_auth`. |
| Claude model names | Six different substring rules (small model, gateway mapping, `/model` aliases, preferred model, default, brand icon) and an unused `ModelInfo::is_claude`. | One classifier: [`agent_core::models`](../../crates/agent_core/src/models.rs). |
| Local MCP server | `peers.rs` described each tool in five matches on its name, and dispatch was a chain of early returns. | [`local_server`](../../crates/girard/src/local_server.rs): one `Tool` entry per tool in its `ToolGroup` (description, schema, parsing, instructions); MCP and DevTools routes are separate modules; the workspace dispatches with one flat match. |
| Ticket stages | Session records saved a copy of the ticket's stage. Kanban synced it by hand, and `implement_ticket` changed it itself. | Kanban owns the stage. Sessions get a runtime [`TicketPhase`](../../crates/girard/src/session.rs) from `Stage::phase`, which is never saved. The session layer no longer depends on `kanban`. |
| Agent setup | Harness, provider, model, effort and mode were declared on sessions, tickets, `SessionDefaults` and `TicketPreferences`. | One `AgentSetup`, flattened so the files keep their field names (tickets still write `execution_mode`). |
| RPC harness drivers | Codex and Copilot each had their own select loop, command enum and process wrapper. | `agent_core::rpc::{drive, ChannelProcess, ProcessCommand}`. |
| Smaller duplication | Two SSE parsers, a second stdio JSON-RPC client in the MCP probe, 13 inlined session lookups, repeated JSON settings load/save code, a two-way image MIME mapping, `x-girard-*` header literals, and git found through `claude_harness`. | Shared `agent_core::sse`, `RpcClient`, `Workspace::session_by_id`, `store::{read_json, write_json, save_setting}`, a single MIME mapping, `agent_core::gateway_headers`, and `agent_core::find_tool`. |

Intentional behaviour changes: OpenAI-compatible upstreams receive Girard's user
agent rather than Copilot's (Copilot still sends its own with its credentials). Old
session files' `ticket_stage` is ignored, since startup has always taken the stage
from the tickets. The Assistant Intercom instructions lost one comma.

Left as before: `workflow_blocked` stays a saved session flag, because session
lifecycle and merge operations set it as well as Kanban. The git runner's
temp-file polling, the per-module `reqwest` clients, and the Claude Code
tool-name vocabulary in `PermissionRequest` are unchanged.

Validation: `cargo clippy --workspace --all-targets` and `cargo fmt --check` pass.
Workspace tests pass: 307 `girard` tests and every other crate's suite. This
environment cannot download CEF, so `gpui_web` was type-checked with its `dox`
feature, and the `girard` tests were run against a stub `libcef` that was not
committed. The macOS and Windows builds are left to CI.

## Third pass: slop, leftovers and migrations (2026-10-26)

A read-only pass over all eleven crates, the scripts, packaging and docs. It
looked for correctness bugs, code that reads as generated (helpers written
again in each module, comments that restate the code, items nobody calls),
leftovers of the Zedpilot → Wisp → Girard and assistants → projects renames,
and migrations that are no longer needed. Nothing was changed in this pass;
each group below is a To Do ticket. **Verified** marks findings re-read at
the cited lines; the rest come from the review and still need confirming when
the ticket starts.

Every migration was at most five days old at the time of this pass. Girard
has a single user, whose data has gone through all of them, so the
migrations and legacy fallbacks are to be deleted (T5). Two caveats: every
existing ticket branch in this repository is still named `wisp/<id>`, and
`Ticket::owns_branch` checks that prefix before deleting a branch. Also, a
few `legacy_migration` helpers also relocate moved projects.

### T1 · Silent data loss in persistence

| Priority | Finding | Fix |
| --- | --- | --- |
| P1 **Verified** | `McpHub::new` (`girard/src/mcp.rs:189`) and `Registry::load` (`providers/src/registry.rs:72`) turn a parse error into an empty config, and the next save overwrites `mcp.json` or `providers.json`. `McpServerConfig` denies unknown fields, so one stray field is enough. | Report the error, keep a `.bad` copy, refuse to save until fixed. |
| P1 | `store::write_atomic` (`girard/src/store/json.rs`) always uses `<name>.json.tmp`; the same ticket is saved from a background operation and from the UI thread. | Unique temporary file in the same folder, then rename. |
| P1 | `kanban::load` (`girard/src/kanban.rs:441`) fails on any unreadable ticket, which blocks the board and every project session. | Skip and log the file, as session loading does. |
| P1 **Verified** | `run_ticket_operation` copies the ticket (`kanban_ui/operations.rs:15`) and `ticket_operation_finished` writes the copy back (`:154`), losing flags, usage and review data changed meanwhile; it saves up to four times. | Merge only the operation's fields into the live ticket and save once. |
| P2 | `AutomationStore::remove` and `WakeupStore::remove` ignore save errors (`automations.rs:142`, `wakeups.rs:79,89`), so a delivered wake-up can fire again after a restart. | Roll back and report, as add and update do. |

Done; all five were confirmed first. The `.bad` guard also covers
`wakeups.json` and `automations.json` (`store::JsonList`), and a wake-up call
is now saved as gone before it is delivered. Still open: `settings.json`,
`projects.json` and the skills file fall back to defaults on a parse error,
and their next save overwrites them.

### T2 · Kanban and session workflow

| Priority | Finding | Fix |
| --- | --- | --- |
| P1 **Verified** | Removing a project deletes only `project_sessions()`, which leaves out reviewers (`workspace/projects.rs:43,255`). On the next start `store::assign_projects` (`store/types.rs`) makes a project of the reviewer's worktree, and `kanban::migrate` turns the reviewer into its Orchestrator. | Delete reviewer sessions too, skip `review_of` sessions in `assign_projects`, report the deletion errors now ignored (`projects.rs:257,272`). |
| P2 | A retry clears and saves `ticket.error` before checking whether the session is busy (`kanban_ui/operations.rs:32-45`). | Check first. |
| P2 **Verified** | `Session::steer` clears `final_plan` before its early return (`session/queue.rs:93-98`). | Clear after the guard. |
| P2 | `git_workflow::text` and the status checks in `kanban/deletion.rs` and `git_sync.rs` read stderr with stdout, so a warning becomes part of `ticket.base` or makes a clean tree "dirty". | Use `git_stdout`. |
| P3 | Deleting a ticket loads every transcript to check a flag already covered by `orchestrator_session_id` (`kanban/deletion.rs:26`); `destination()` runs `git` twice (`git_workflow.rs:16`). | Drop the check; compute once. |

### T3 · Containers, files and paths

| Priority | Finding | Fix |
| --- | --- | --- |
| P2 **Verified** | `ContainerSpec::fingerprint` (`containers.rs:376`) covers the image and mounts but not the runtime or agent, so a session keeps its old container after a Container ↔ MicroVM or agent change. | Include both. |
| P2 **Verified** | `ImageHub::remove_home` (`containers/images.rs:339`) runs `podman volume rm -f`, which stops the containers using it, while the delete dialog says sessions keep running. The volume is per agent but the parameter is `sandbox_id`. | Rename, drop `-f` or skip while in use, align the dialog. |
| P2 **Verified** | `canvas::files::rename` (`canvas/files.rs:190`) skips the exists check for case-only renames, so on Linux `a.txt` → `A.txt` replaces a separate `A.txt`. | Skip only when both paths are the same file. |
| P3 | `tilde` (`settings_dialog/harness_rows.rs:40`) is a string-prefix test (`/home/u` matches `/home/user2`) and duplicates `workspace::display_path`. | Use `display_path`. |
| P3 | `markdown::local_path` neither percent-decodes `file://` URLs nor keeps `#` in plain paths; `data_url_image` hashes the whole data URL on every draw (`markdown.rs:93-196`). Browser profiles `a:b` and `a_b` collide (`canvas/browser.rs:122`). The login-shell reader can wait forever when a daemon inherits stdout (`shell_env.rs:172`, not reproduced). | Decode; cheaper cache key; hash the scope; stop reading at the marker. |

### T4 · Model selection and gateway streaming

| Priority | Finding | Fix |
| --- | --- | --- |
| P1 **Verified** | `agent_core::models::newest_of` (`models.rs:67`) and `resolve_claude_model` (`gateway/src/server/prepare.rs:164`), like `harness_preferred` (`provider_hub.rs:760`), pick the "newest" model by string order: `us.anthropic.claude-sonnet-4-5` beats `global.anthropic.claude-sonnet-5-5`, `4.10` sorts below `4.5`. | Order by `(claude_version(id), id)`. |
| P1 | The three stream decoders' `end()` (`gateway/src/wire/{chat,messages,responses}/stream.rs`) report a body that stops without its terminal event as a normal end of turn. | Emit an error event when no terminal event was seen. |
| P2 | Copilot model lists sort by name, then `dedup_by` id, which drops adjacent duplicates only (`providers/src/copilot.rs:179`, `copilot_auth/src/models.rs:170`). | Sort by id, or deduplicate through a set. |
| P2 | Changing the model of a Copilot CLI session on the gateway sends `session/set_model`, which `start()` deliberately avoids, and reports success (`copilot_harness/src/driver.rs:186`). | Restart the session instead; confirm by hand. |

### T5 · Migrations and legacy compatibility to delete

| Area | Code |
| --- | --- |
| One-shot startup migrations | `assistant_migration` (+ `SessionRecord::legacy_assistant_id`), `kanban::migrate` (pre-Kanban), `legacy_migration` (Wisp data folder, containers, conversations), `sandboxes::migrate`, `code_review::LegacyReviewer`, `Settings::migrate`. |
| Startup cleanups | `ImageHub::remove_agent_images` and `AGENT_LABEL`, `canvas::route_files`, `canvas::browser::remove_old_files`, the "Master" → "Orchestrator" title rename in `workspace/initialization.rs`. |
| Serde aliases and old fields | `project_master`, `master_session_id`, `UpdateMaster`, `claude_session_id`, `agent` on `ContainerPrep`, `wisp_tools`; the Copilot default provider for sessions predating providers, old Claude mode names, the V1 board-order format, the old icon cache name, the usage recount for sessions predating token totals. |
| Wisp names | `<wisp_plan>`, `<wisp_review>`, `<wisp_merge_ready/>`; `wisp`/`wisp:<stage>` issue labels; `.wisp/` hooks and `WISP_*` hook variables; `wisp.githubAccount`; `WISP_DATA_DIR`; the gateway's `wisp:` reasoning marks; `dev.uxsoft.wisp.*` secrets and vault; `wisp/` branches (last, once no ticket uses one). |
| Zedpilot names | `dev.zedpilot.*` secrets (each missing secret costs extra keychain lookups), `PermissionMode`'s `Interactive`/`Autopilot` aliases, the `bypassPermissions` mapping in the Codex and Copilot harnesses, the old installs `install-linux.sh` removes. |
| Docs | README "Upgrading from Wisp" and "Upgrading from assistants", and the notes on `WISP_DATA_DIR`, Wisp's vault and `zedpilot` data. |

Kept, but moved: `rebased`, `repair_worktrees_in` and `move_claude_conversations`
are also used to relocate a project (`workspace/projects.rs:488-525`). Not a
shim despite its name: `Generation::legacy` means "before extended thinking".

### T6 · Renames left unfinished

- `copilot_proxy` → `gateway`: `ProxyHandle`, `ProxyEndpoint` and its `proxy` field, "proxy" comments, the `msg_proxy`/`chatcmpl_proxy` ids.
- Zedpilot's `zp` prefix in per-launch values: gateway and local-server secrets (`zp-`, `zp-cdp-`), MCP variables (`ZP_MCP_<n>_<name>`), Claude control request ids (`zp_<n>`).
- OpenAI-compatible and dev providers build `copilot_auth::Model`, Copilot-only fields included, and `upstream_model`/`model_info` take it (`providers/src/openai.rs`, `lib.rs:145`). Comments call generic gateway rules Copilot's (`server.rs:334`, `prepare.rs:86`, `repair.rs:26`).
- Containers are described as per agent where they are per session, built from a sandbox's image (`containers/sessions.rs:1`, `session/container.rs:2`, `provider_hub.rs:690`); the agent form calls its sandbox picker "Isolation". UI previews and fixtures still show `wisp/fix-login` and `uxsoft/zedpilot`.

### T7 · Helpers written more than once

| Concern | Copies |
| --- | --- |
| Truncation with an ellipsis | Seven, counting bytes or characters: `chat.rs`, `notifications.rs`, `workspace/launch_dev.rs`, `new_project_dialog.rs`, `session/queue.rs`, `kanban/review.rs`, `local_server.rs`. |
| Relative times, durations, plurals | Two `ago` functions with different output (`workspace.rs`, `usage_panel.rs`), two identical `duration`s, about ten hand-made plurals. |
| JSON settings files | `store::{read_json, write_json, save_setting}` exist but are written out again in `clone_dialog.rs`, `new_project_dialog.rs`, `kanban.rs`, `kanban_order.rs`, `canvas/terminal/font.rs`, `search_tool.rs`, `girard_tools.rs`, `mcp.rs`; seven "kept in its own file" globals; `AutomationStore` and `WakeupStore` are near copies. |
| Infrastructure | Five global-hub `init`/`hub`/`change` sets; about seven HTTP client builders and four `girard/<version>` user agents; two GitHub REST clients (`kanban/issues.rs`, `kanban/pulls.rs`) matching errors by string; two CLI sign-in loops (`providers/src/claude.rs`, `bedrock/src/sso.rs`); SSE parsing outside `agent_core::sse` (`gateway/src/wire.rs:382`, `providers/src/bedrock.rs:58`); three harness config-folder lookups; the `CLAUDE_CODE_USE_*` flags in three places; three fallback `AgentSetup`s; three unique-name loops. |
| Settings UI | Form-input setup in five dialogs; endpoint and Bedrock forms near copies; three inline delete banners while `confirm::Confirm` exists, and MCP "Remove server" deletes keychain values without asking; three "Discard changes?" guards; a copy of `settings_dialog::field`; two image prebuild rules; two picker pin-and-group layouts. |
| Prompts | The merge and plan markers spelled out in prompt text instead of taken from `MERGE_READY` and the plan tags. |

### T8 · Dead code, dependencies and stale text

- Unused dependencies: `girard` → `copilot_auth`, `providers` → `claude_harness`, `serde` in `bedrock` and `gateway`, `tracing-subscriber` (dev) in `copilot_auth`, `gateway`, `providers`.
- Items without callers outside tests: `AgentEvent`, `Harness::route`; in `copilot_auth`, `claude_models`, `is_claude`, `supports_messages_api`, `Limits`, unread fields and `oauth_token`; the providers' `config()`; `bedrock::Session::region`, `ServiceError::code`, `signed_in`; `HASH_LABEL`, written but never read. Public modules and items used only inside their crate.
- Simplifications: needless `#[cfg(not(test))]` gates, a double tool lookup, `Stage::phase` returning an `Option` that is always `Some`, a lookup then `unwrap`, a test asserting a copy of the condition it should test, a duplicate route test, two `emit`s per driver, three `allow(clippy::…)` signatures that want a struct.
- Wrong or stale text: the doc comment on `Session::toggle_expanded`; two stacked doc comments in `codex_harness/src/events.rs`; `github.rs`' module doc; the README's `Session` trait, its secrets fallback without `systemd-creds`, its "per-session" gateway key (one per launch).
- Layout and cost: `#[path]` mounts in `kanban.rs`, `workspace.rs` and `kanban_ui.rs`; two `project_analytics.rs`; `npx()` searched on every settings render; per-row clones in the chat list.
