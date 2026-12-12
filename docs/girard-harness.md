# Girard's harness

Girard's own coding-agent harness (`crates/girard_harness`) runs inside the
app. It is a fourth `HarnessKind` next to Claude Code, Codex and Copilot
CLI. It reaches every provider Girard's gateway serves, through the
gateway's in-process client: Copilot, Bedrock, OpenAI-compatible
endpoints, Ollama, and an Anthropic API key. It never uses the Claude or
ChatGPT subscriptions, whose sign-ins belong to their own CLIs. It has no
command line; Girard drives it through the same `Harness` and
`AgentProcess` traits as the others.

## Why: the Freehand result

*Freehand: The Bitter Lesson Comes to Agent Harnesses* (Zeng et al., arXiv
2612.02442, Microsoft, December 2026) argues that harness presets help
weaker models but hold frontier models back. Presets here means
prescriptive prompts, dozens of tools, fixed timeouts and threshold
compaction. Freehand gives the model four things:

- a ~200-word prompt that describes the runtime and prescribes nothing;
- one `bash(command, timeout_s?)` tool, with the timeout the model's choice
  (default 120 s, up to a day);
- its own context: the live history as `transcript.json` in the provider's
  message format. The model may edit it between tool calls (condense, drop,
  or add a picture to look at); an invalid edit is undone with the reason;
- a meter after every turn: turn, context size, tokens (cached), cost and
  time.

Results the paper reports:

- **Frontier models** (Opus 5.5, GPT-6-astra, Gemini 4 Carbon), across five
  benchmarks: against each model's own harness (Claude Code, Codex, Gemini
  CLI), +5.1 points on average at 49% lower cost, and the fastest runtime.
  It also beats OpenCode, Pi, DeepSeek Harness and a bash-only baseline.
- **Ablations:**
  - Most of the gain comes from the prompt and the single tool. Putting
    Codex's prompt and tools back costs 2.5 to 3.8 points and adds 53–68%
    to cost.
  - Self-managed context mostly saves cost on long tasks (−7% to −19%).
  - A fixed 30-second timeout drives polling loops: up to 12× the cost.
- **Caveat:** with lower-tier models (Sonnet 5.5, GPT-6 Sol) the first-party
  harnesses win by 5–7 points. The paper calls this "from crutch to cage".

## How it compares

| | Claude Code | Codex | Girard's harness (freehand / guided) |
|---|---|---|---|
| Prompt | Long, prescriptive, with runtime `<system-reminder>`s | Long, prescriptive | ~200 words, descriptive / a short workflow |
| Tools | 30+ built-in | PTY `exec_command` + `write_stdin`, `apply_patch`, `update_plan`, subagents | `bash` + Girard's tools (below) + MCP / adds Read, Edit, Write, Grep, Glob |
| Timeouts | 120 s default, 10 min max | early-returning PTY, polled | the model's `timeout_s` (default 600 s), `run_in_background` |
| Context | threshold auto-compaction, old tool results cleared | 90% auto-compaction | the model edits its transcript; a summary only when the next request wouldn't fit / compaction at 85% |
| Permissions | modes, rules, hooks | sandbox modes (Seatbelt, Landlock), approvals | read-only classifier, Girard's reviewer in Auto, Landlock / Seatbelt in Plan |
| Extensions | plugins, skills, hooks, MCP | plugins, skills, hooks, MCP | Claude-format plugins, skills, hooks, MCP |
| Models | Anthropic Messages | OpenAI Responses | any the gateway serves, in its richest format |
| Live suite (simulated, 2026-12-12) | 38 ✅ 2 ⚠️ 3 ❌ | 39 ✅ 2 ⚠️ 1 ❌ | **42 ✅** (1 skipped) |

The live suite is the 43 scenarios in
[`harness-integration.md`](harness-integration.md). Girard's harness passes
all of them on the scripted model (`web_search` was skipped on 2026-12-12, when
DuckDuckGo refused the search, and passed on 2026-12-10), including the rows
where the CLIs fall short: switching the model on Claude Code and Codex,
Copilot's nesting of subagent calls, and Claude Code's plan mode letting a write
through after one click.

## What the model gets

**Freehand profile.**
- The prompt describes the session, the shell, the transcript (path, format,
  how to add a picture), the meter, and Girard's tools, and ends: "Nothing
  else is decided for you."
- `bash`: `bash -lc` in the session's folder (in its container for a
  sandboxed session). The model sets each command's timeout; the default is
  10 minutes rather than Freehand's 2, from E5. Output is combined and capped at 30,000 characters,
  head and tail; the whole output is saved to a file whose path the result
  names. `run_in_background` reports the end of the command as a message
  of its own, which starts a turn when none is running.
- Girard's tools, with Claude Code's names, so Girard's cards and transcript
  treat them alike:
  - `TodoWrite`: the to-do list above the composer;
  - `AskUserQuestion`: the question card;
  - `ExitPlanMode`: the plan card. It is offered in every mode, so the tool
    list (and the prompt cache) doesn't change mid-turn;
  - `Task`: a sub-agent whose calls nest under its call;
  - `ReportFindings`: in code reviews.
- MCP servers' tools, named `mcp__<server>__<tool>`: Girard's own server, the
  browser's, the user's and plugins'.
- `AGENTS.md` and `CLAUDE.md` from the repository root down to the session's
  folder, plus `~/.girard/AGENTS.md`.

**Guided profile.** Adds `Read`, `Edit`, `Write`, `Grep` and `Glob`, a prompt
with a short workflow (understand, plan with a to-do list, change, verify,
summarize), and compaction at 85% of the window. It has no transcript
editing and no meter.

**Auto** (the default, in Settings → Harnesses) picks freehand. The paper's
crossover, where guided wins on weaker models, didn't show on our benchmark: even a
7.5B local model (gemma4) did as well with freehand as with guided, on half the input
tokens and two thirds of the time ([`benchmarks.md`](benchmarks.md), E1). Guided stays
a choice for models that turn out to need it. Experiments set the knobs with
`GIRARD_HARNESS_PROFILE` and `GIRARD_HARNESS_OVERRIDES`; see
`girard_harness::Overrides`.

## How it works

- **Model client.** `model_gateway::Client::stream` sends an IR request
  through the upstream's richest wire: Messages for Claude models, Responses
  for OpenAI's, Chat Completions otherwise. It uses the same codecs, learned
  repairs and retries as the HTTP gateway, without a loopback socket. The
  initiator (user or agent) is worked out from the request, so Copilot bills
  one premium request per prompt.
- **The turn loop** (`agent.rs`):
  1. Stream the answer, showing text and thinking as they come.
  2. Run the tool calls.
  3. Append the meter.
  4. Read the transcript back: an edit replaces the history, and the
     unedited prefix keeps its prompt cache.
  5. Take any messages the user steered in, and go round again.

  Retries back off on 429 and 5xx. A prompt that is too long is compacted
  once and retried. A 401 is reported so Girard offers to sign in again.
- **Sessions** live in `<data>/harness/sessions/<id>/`:
  - `transcript.json` and `state.json` (model, wire, meter, allowed
    commands, to-dos), which resume reads with no replay;
  - `usage.jsonl`, which Girard's token analytics read;
  - `outputs/`, the saved command outputs.

  A sandboxed session's container mounts this folder.
- **Permissions:**
  - **Manual:** asks before any command that `agent_core::read_only` can't
    show only reads inside the project or Girard's skills. "Always allow"
    covers that exact command for the session.
  - **Auto:** asks the same way, and Girard's auto reviewer answers.
  - **Plan:** runs commands under Landlock (Linux 6.2 or later, whose ABI
    can refuse truncating files, required to be fully enforced) or Seatbelt (macOS). The filesystem is read-only except the
    session's folder and the temporary folders (not when the project is
    inside one). Where neither sandbox works, only read-only commands run.
  - **Full access:** asks nothing.
  - Trusted MCP servers (Girard's own) never ask.
- **Plugins** (`plugins.rs`) use Claude Code's format: a marketplace is a
  Git repository or folder with `.claude-plugin/marketplace.json`.
  - The harness answers Claude Code's `plugin` commands with the same JSON,
    so Girard's marketplace installs, updates and removes plugins for it as
    for the CLIs.
  - Plugins bring skills, slash commands (`/plugin:command`), sub-agent
    types and MCP servers.
  - Their hooks (PreToolUse, PostToolUse, UserPromptSubmit, SessionStart)
    run only once the user trusts them as they are.
- **Safety.** The harness runs in Girard's process, so its loop runs on the
  tokio runtime inside `catch_unwind`. A panic ends the session with an
  error and leaves the app running.

## Benchmark

[`bench/README.md`](../bench/README.md) describes `girard-bench`. It has 30
tasks with hidden checks, `validate`, a no-quota `smoke` run, and a
Terminal-Bench adapter. Every arm runs on the same model of the same
provider through Girard's gateway, so the harness is the only thing that
differs. The experiments:

| | Question | Arms |
|---|---|---|
| E1 | Girard's harness vs. the incumbents | girard/freehand, Claude Code, Codex; a frontier and a cheaper model |
| E2 | Which profile per model tier | freehand vs. guided, both models |
| E3 | Context management | transcript self-management vs. 90% threshold compaction (long-output and long-running tasks) |
| E4 | Prompt and meter | footer on vs. off; base prompt vs. a "verify before finishing" line |
| E5 | Execution limits | default timeout 120 s vs. 600 s; output cap 16K vs. 64K characters; saved outputs on vs. off |
| TB | An outside check | the E1 winner vs. Claude Code on a Terminal-Bench subset |

[`benchmarks.md`](benchmarks.md) holds the results and what they changed in
the defaults.
