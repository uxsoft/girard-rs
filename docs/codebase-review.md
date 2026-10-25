# Codebase review and restructuring

Reviewed 2026-10-08. Coverage spans all nine workspace crates, their tests/examples,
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
| P1 | Messages request repairs were cached globally by model name. Two providers exposing the same model, provider replacement, or a late response from a replaced provider shared those repairs. | A provider accepting a parameter must receive it even if another provider rejected it. Previously, parameters could silently disappear. | **Implemented.** Each upstream registration owns its model repair cache; requests retain that registration through an `Arc`. Replacement/removal separates old in-flight repairs from new registrations. Three loopback HTTP regressions failed before the fix and pass afterward. See [registration ownership](../crates/gateway/src/server.rs), [request preparation](../crates/gateway/src/server/prepare.rs), and [tests](../crates/gateway/src/server/tests.rs). |
| P1 | `RpcClient::request` inserted a new pending request after the stdout reader had already drained the map on child exit. The failed outbound send was ignored. | Calls after process exit must fail promptly. Previously, the receiver waited indefinitely and could strand a harness operation. | **Implemented.** A closed flag and pending requests share one lock; reader closure, writer failure, and failed enqueue close pending requests. The bounded post-exit regression timed out before the fix and passes afterward. See [RPC transport](../crates/agent_core/src/rpc.rs). |
| P2 | Both streaming translators decoded individual network chunks with `from_utf8_lossy`. A chunk ending inside a multibyte character corrupted otherwise valid Unicode. | Streaming text and tool JSON must preserve bytes across HTTP chunk boundaries. | **Implemented.** Shared byte-oriented line framing decodes only completed lines. The integration regression failed before the fix and passes for both APIs afterward; framing tests cover every byte split and CRLF. See [framer](../crates/agent_core/src/sse.rs) and [translator regressions](../crates/gateway/src/stream_tests.rs). |
| P1 | RPC trace logging recorded complete outbound/inbound JSON lines. ACP setup can include MCP environment/header secrets in those payloads. | Enabling RPC trace diagnostics should not itself dump those credentials or conversation payloads. | **Implemented, verified by inspection.** Wire trace events now contain direction and byte count, not raw payloads. The Claude adapter likewise omits raw protocol payloads from trace/unparsed-message diagnostics. This is not a general redaction guarantee for child stderr, which remains diagnostic output. See [RPC transport](../crates/agent_core/src/rpc.rs) and [Claude process handling](../crates/claude_harness/src/process.rs). |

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
| P2 / **Unconfirmed runtime impact** | [ProviderHub endpoint mutations](../crates/girard/src/provider_hub.rs) call [registry mutations](../crates/providers/src/registry.rs) synchronously, including keychain calls. The secrets API explicitly warns that unlocking can block. | Inject a slow/unlocking keychain backend, reproduce the UI stall, and move endpoint mutations to background tasks with saving/error state, following the existing MCP settings pattern. |
| P2 / **Deferred design work** | [Endpoint registry](../crates/providers/src/registry.rs) changes in-memory configuration and keychain state before the configuration file save completes. Partial failure can leave those stores inconsistent. | Add fault-injection tests for each persistence step; design rollback/retry across keychain and JSON storage together rather than treating this as a mechanical extraction. |
| P2 / **Unconfirmed concurrent failure** | [Atomic application writes](../crates/girard/src/store.rs) and endpoint registry writes use deterministic `.json.tmp` names. Atomic rename alone does not serialize two writers to the same destination. | Reproduce concurrent writes with a controlled test, then choose unique temporary files plus ownership/serialization guarantees. Preserve platform-specific replacement behavior. |
| P2 / **Unconfirmed operational impact** | [RPC requests](../crates/agent_core/src/rpc.rs) now fail on closure, but cancellation of an individual waiting future does not immediately remove its pending entry. A live, silent child can retain it until response/exit. | Add a cancellable-request guard and a cancellation/late-response test before adding transport-wide deadlines; timeout policy belongs to callers. |
| P2 / **Unconfirmed platform behavior** | [Tool discovery](../crates/agent_core/src/tools.rs) tests literal command filenames; Windows executable-extension/PATHEXT behavior has no local platform coverage. | Test `.exe` and CLI shim discovery on Windows and implement platform-aware lookup if required. |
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
| Harness facts | Route matrix, effort levels, tool lookup, install hints and the preferred model were separate matches across `agent_core`, the harness crates and the app. | One [`HarnessSpec`](../crates/agent_core/src/harness_spec.rs) per harness; `route()` is derived from it. A test pins all twelve harness/provider routes. |
| Model gateway | `copilot_proxy` served every provider but used Copilot's model type and a `Flavor::Copilot` switch. | Renamed [`gateway`](../crates/gateway/src/lib.rs): `UpstreamModel`, plus `Upstream` hooks (`request_headers`, `map_model`, `serves_unlisted`). `CopilotUpstream` lives in `providers`; the gateway no longer depends on `copilot_auth`. |
| Claude model names | Six different substring rules (small model, gateway mapping, `/model` aliases, preferred model, default, brand icon) and an unused `ModelInfo::is_claude`. | One classifier: [`agent_core::models`](../crates/agent_core/src/models.rs). |
| Local MCP server | `peers.rs` described each tool in five matches on its name, and dispatch was a chain of early returns. | [`local_server`](../crates/girard/src/local_server.rs): one `Tool` entry per tool in its `ToolGroup` (description, schema, parsing, instructions); MCP and DevTools routes are separate modules; the workspace dispatches with one flat match. |
| Ticket stages | Session records saved a copy of the ticket's stage. Kanban synced it by hand, and `implement_ticket` changed it itself. | Kanban owns the stage. Sessions get a runtime [`TicketPhase`](../crates/girard/src/session.rs) from `Stage::phase`, which is never saved. The session layer no longer depends on `kanban`. |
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
