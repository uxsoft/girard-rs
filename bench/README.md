# Harness benchmark

`girard-bench` (`crates/bench`) runs coding tasks with Girard's own harness,
Claude Code or Codex on the **same model of the same provider**, through
Girard's gateway. It checks each run with the task's hidden test, and
records score, tokens, cost at list prices, time, turns, tool calls,
transcript edits and compactions. [`docs/benchmarks.md`](../docs/benchmarks.md)
holds the results; [`docs/girard-harness.md`](../docs/girard-harness.md) explains
what they decided.

## Tasks

`bench/tasks/<id>/`:

- `task.toml`: the prompt, category, tags and time limit.
- `repo/`: the starting repository.
- `setup.sh`: generates large or historical fixtures, such as 200,000-line
  logs or a Git history to bisect, so the repository stays small. Optional.
- `verify.sh`: the hidden check. It is never in the working copy; it runs
  there after the agent finishes.
- `solution.patch`: a reference solution, used only by `validate`.

There are 30 tasks across these categories:

| Category | Tasks | What it exercises |
|---|---|---|
| bugfix | py-paginate, py-duration, js-slugify, js-semver, rs-roman, rs-ring, c-overflow | reading code, edge cases |
| feature | py-lru, py-config-defaults, py-retry, py-cli-limit, js-emitter, js-deep-merge, js-pool, rs-wordfreq | writing to a spec |
| refactor / multi-file | py-rename, multi-feature-flag, multi-exporter | consistent changes across files |
| debugging | py-ci-log, sh-log-needle, git-bisect | finding the needle in long output or history |
| data | py-sales-report, sh-ini-to-json | scripting over data |
| build / performance | c-make, py-perf-dupes | toolchains, algorithmic fixes |
| long-running | long-build, long-tests | commands over two minutes: timeouts and polling |
| research | research-api, research-changelog | finding facts in vendored docs |
| planning | plan-doc | a plan without code changes |

The tags `long-output`, `long-running`, `research` and `git` pick the subsets
the context and timeout experiments use.

## Running

```sh
cargo build -p bench --release
B=target/release/girard-bench

$B validate                       # every check fails as it starts, passes with the solution
$B smoke                          # the runner end to end, on a scripted model: no quota
$B run --exp E1 --harness girard --profile freehand --provider copilot \
       --model claude-opus-4.5 --rounds 2 --max-premium 200
$B run --exp E1 --harness claude-code --provider copilot --model claude-opus-4.5 --rounds 2
$B run --exp E1 --harness codex --provider copilot --model claude-opus-4.5 --rounds 2
$B report                         # docs/benchmarks.md from target/bench/results.jsonl
```

- `--provider` is a provider id from Girard's Settings → Providers, which
  must be signed in on this computer. Copilot's sign-in is in the system
  keychain, or `GIRARD_GITHUB_TOKEN`.
- `--harness girard` takes `--profile auto|freehand|guided` and
  `--overrides '<json>'`, the knobs in `girard_harness::Overrides`: `footer`,
  `bash_timeout_s`, `max_output_chars`, `spill`, `self_managed_context`,
  `compact_at`, `prompt_suffix`, `file_tools`. `--variant` names the arm in
  the report.
- `--tasks` takes ids, categories or tags, comma-separated.
- `--max-premium N` stops before a run whose estimate (runs × the model's
  premium multiplier) is over N.
- Each run gets a fresh working copy in a temporary folder, and each CLI a
  configuration folder of its own.

Runs execute on this computer by default, with the runner's permissions:
every command the agent asks for is approved. For isolation, build
`bench/image/Containerfile`, start a container that mounts the scratch
folder at the same path, and pass `--container <name>`.

## Terminal-Bench

`bench/harbor/girard_agent.py` is a Harbor external agent. The harness runs
on the host, and its commands run in the task's container through
`docker exec`:

```sh
harbor run -d terminal-bench@2.0 --tasks <ids> \
    --agent-import-path bench.harbor.girard_agent:GirardAgent \
    -m copilot/claude-opus-4.5 --ak harness=girard --ak profile=freehand
```

There the transcript stays on the host, so transcript editing is off; the
meter stays on.
