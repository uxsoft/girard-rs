# Harness benchmark

`girard-bench` ([`bench/README.md`](../bench/README.md)) runs the 30 tasks in
`bench/tasks` with Girard's harness, Claude Code and Codex on the same model of the
same provider, and checks each run with its hidden test.
[`girard-harness.md`](girard-harness.md) covers the harness and the questions the
experiments asked. The tables at the end are generated; this part is not.

## The runs of 2026-12-10/11

**Model.** All runs used `gemma4:latest` (7.5B, Q4), on the developer's Ollama
0.40.21, served through Girard's gateway. Every harness talked to the same server
and model, and every run was free. That makes this a lower-tier model in the
paper's terms: the tier where the paper found presets help (its "crutch").
Frontier models weren't run; see "Not run" below.

**Data.** The runs' records are in `bench/results/2026-12-gemma4/results.jsonl`;
`girard-bench report --out bench/results/2026-12-gemma4` regenerates the tables.

**Size.** 396 runs: E1 is 4 arms × 30 tasks × 2 rounds; E3, E4 and E5 run 2
rounds on 7- to 12-task subsets. With two rounds the intervals are wide. Read the
paired 95% intervals in the tables below, not just the means.

### What we found

- **E1: Girard's harness against the incumbents.**
  - **Freehand vs. Claude Code:** Girard's harness on the freehand profile solved
    61.7% of tasks, against 43.3% for Claude Code. The paired difference is −18.3
    points for Claude Code (95% CI −31.7 to −5.0; 12 tasks lost, 3 won; sign test
    p = 0.04).
  - **Tokens:** Claude Code sent 3.4× the input tokens. Its system prompt and
    tool list go out with every request.
  - **Codex** solved 21.7%. That is mostly a handicap of the route: behind the
    gateway, Codex offered neither `update_plan` nor `apply_patch` for `gemma4`
    (Girard turns both on since 2026-12-12), and made about 3 tool calls per task
    against 6.5 for Girard's harness. It is not a verdict on Codex with its own models.
- **E2: freehand vs. guided on a small model.**
  - **Score:** the guided profile (file tools, a workflow prompt, compaction)
    solved 63.3%, a difference of +1.7 points (CI −11.7 to +16.7).
  - **Cost:** it used 90% more input tokens and 1.5× the time.
  - **Against the paper:** the paper's crossover didn't show up even on a 7.5B
    model, on these tasks.
  - **Decision:** **Auto now picks freehand for every model.** Guided stays a
    choice.
- **E3: context management.**
  - **The transcript went unused:** gemma4 never edited its transcript (0 edits
    in 14 runs).
  - **Score:** without the transcript paragraph and with compaction at 90%
    (which never triggered), the score was +7 points (CI −14 to +29), on 55% fewer
    input tokens. On a model that doesn't manage its context, the description of
    how to is overhead.
  - **Against the paper:** it reports frontier models editing their transcript on
    23–64% of long tasks, so we keep it for freehand.
  - **Next:** E3 needs a frontier model to say more.
- **E4: the prompt and the meter.**
  - **The meter:** without it, the score was +8 points (CI −17 to +38) but used
    3.4× the input tokens and nearly twice the turns. The meter makes the model
    economical, as the paper says. **It stays on.**
  - **A "verify before you finish" line:** +17 points (CI −8 to +42, p = 0.69)
    for 2.4× the tokens. That is promising but not established, and it is exactly
    the kind of preset the paper finds costly on frontier models. **Not
    adopted**; the guided profile's prompt already says to verify.
- **E5: execution limits.**
  - **Default timeout:** 600 s instead of 120 s gave the same score on 44% fewer
    input tokens and a third fewer turns. Long builds and test runs weren't cut off
    and run again. **The freehand default is now 600 s**; the model still sets each
    command's timeout.
  - **Output cap:** 16K characters instead of 30K lost 21 points (CI −57 to +7).
    **The cap stays at 30K.**
  - **Bigger output, no saved file:** 64K without saving the whole output to a
    file changed nothing measurable. Saved outputs stay, as the safer default for
    huge outputs.

### A runner bug in these numbers

Until the code review fixed it, the runner ended a run as soon as a background
command finished, before Girard's harness began the turn that acts on it. Runs
that start a long build or test suite in the background (`long-build`,
`long-tests`) could be scored as failures they weren't, so Girard's long-running
scores here may be understated. Claude Code reports its background tasks
differently and wasn't affected.

### Not run

- **Frontier models and the subscription comparison** (Copilot's Claude and GPT
  models). They need a Copilot sign-in on the computer running the benchmark,
  which the session that produced these numbers didn't have. The commands are in
  `bench/README.md`. Until they run, the freehand defaults rest on the paper's
  frontier results plus these small-model runs.
- **Terminal-Bench.** `bench/harbor/girard_agent.py` is untested: Harbor and
  Docker weren't available.
- **Cost.** Local models have no list price, so the cost columns read $0 and the
  paired tables compare input tokens instead.

<!-- girard-bench:begin (generated by `girard-bench report`) -->

Generated by `girard-bench report` from `target/bench/results.jsonl`. See `bench/README.md` for the tasks and how to run them, and `docs/girard-harness.md` for what the experiments asked.

Scores are the share of tasks whose hidden check passed. Cost is at the providers' list prices (what the tokens would cost on the API), whatever the run was billed. With two or three rounds per arm the comparisons are **exploratory**: read the intervals, not just the means.

## E1 harnesses (gemma4 7.5B, Ollama)

| Arm | Runs | Score | Cost / task | Cost / solved | Input (cached) | Output | Time / task | Turns | Tool calls | Edits | Errors |
|---|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|
| girard/freehand · gemma4:latest | 60 | 61.7% ± 2.4 | $0.000 | $0.000 | 22K (82%) | 4.2K | 0.9 min | 7.5 | 6.5 | 0.0 | 0 |
| girard/guided · gemma4:latest | 60 | 63.3% ± 0.0 | $0.000 | $0.000 | 43K (76%) | 5.1K | 1.4 min | 7.4 | 6.4 | 0.0 | 2 |
| claude-code · gemma4:latest | 60 | 43.3% ± 0.0 | $0.000 | $0.000 | 74K (76%) | 3.7K | 1.3 min | 5.7 | 5.1 | 0.0 | 0 |
| codex · gemma4:latest | 60 | 21.7% ± 7.1 | $0.000 | $0.000 | 55K (13%) | 3.4K | 0.8 min | 1.0 | 3.0 | 0.0 | 0 |

Paired by task against **girard/freehand · gemma4:latest** (per-task mean over rounds; Δ in points, 95% bootstrap CI; sign test on tasks that differ):

| Arm | Tasks | Δ score | 95% CI | Wins / losses | p | Δ cost | Δ input tokens |
|---|--:|--:|--:|--:|--:|--:|--:|
| girard/guided · gemma4:latest | 30 | +1.7 | [-11.7, +16.7] | 6 / 6 | 1.00 | – | +90% |
| claude-code · gemma4:latest | 30 | -18.3 | [-31.7, -5.0] | 3 / 12 | 0.04 | – | +231% |
| codex · gemma4:latest | 30 | -40.0 | [-58.3, -23.3] | 3 / 18 | 0.00 | – | +143% |

By category (score):

| Category | girard/freehand · gemma4:latest | girard/guided · gemma4:latest | claude-code · gemma4:latest | codex · gemma4:latest |
|---|--:|--:|--:|--:|
| bugfix | 79% | 79% | 71% | 21% |
| build | 100% | 100% | 50% | 0% |
| data | 100% | 75% | 50% | 50% |
| debugging | 33% | 50% | 0% | 0% |
| feature | 62% | 56% | 38% | 19% |
| long-running | 75% | 75% | 50% | 25% |
| multi-file | 50% | 100% | 50% | 25% |
| performance | 100% | 50% | 100% | 0% |
| planning | 50% | 50% | 0% | 100% |
| refactor | 0% | 0% | 0% | 50% |
| research | 0% | 25% | 25% | 0% |

## E3 context (freehand, gemma4)

| Arm | Runs | Score | Cost / task | Cost / solved | Input (cached) | Output | Time / task | Turns | Tool calls | Edits | Errors |
|---|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|
| girard/freehand [self-managed] · gemma4:latest | 14 | 42.9% ± 20.2 | $0.000 | $0.000 | 74K (82%) | 7.8K | 1.7 min | 6.7 | 5.6 | 0.0 | 0 |
| girard/freehand [compact at 90%] · gemma4:latest | 14 | 50.0% ± 30.3 | $0.000 | $0.000 | 33K (79%) | 2.6K | 1.0 min | 5.7 | 4.7 | 0.0 | 0 |

Paired by task against **girard/freehand [self-managed] · gemma4:latest** (per-task mean over rounds; Δ in points, 95% bootstrap CI; sign test on tasks that differ):

| Arm | Tasks | Δ score | 95% CI | Wins / losses | p | Δ cost | Δ input tokens |
|---|--:|--:|--:|--:|--:|--:|--:|
| girard/freehand [compact at 90%] · gemma4:latest | 7 | +7.1 | [-14.3, +28.6] | 2 / 1 | 1.00 | – | -55% |

By category (score):

| Category | girard/freehand [self-managed] · gemma4:latest | girard/freehand [compact at 90%] · gemma4:latest |
|---|--:|--:|
| data | 100% | 50% |
| debugging | 0% | 50% |
| long-running | 75% | 75% |
| research | 25% | 25% |

## E4 prompt and meter (freehand, gemma4)

| Arm | Runs | Score | Cost / task | Cost / solved | Input (cached) | Output | Time / task | Turns | Tool calls | Edits | Errors |
|---|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|
| girard/freehand [base] · gemma4:latest | 24 | 50.0% ± 11.8 | $0.000 | $0.000 | 16K (73%) | 4.6K | 0.8 min | 7.4 | 6.4 | 0.0 | 0 |
| girard/freehand [no meter] · gemma4:latest | 24 | 58.3% ± 0.0 | $0.000 | $0.000 | 55K (92%) | 7.7K | 1.5 min | 13.1 | 12.1 | 0.0 | 0 |
| girard/freehand [+verify line] · gemma4:latest | 24 | 66.7% ± 11.8 | $0.000 | $0.000 | 39K (88%) | 6.1K | 1.1 min | 9.5 | 8.5 | 0.0 | 0 |

Paired by task against **girard/freehand [base] · gemma4:latest** (per-task mean over rounds; Δ in points, 95% bootstrap CI; sign test on tasks that differ):

| Arm | Tasks | Δ score | 95% CI | Wins / losses | p | Δ cost | Δ input tokens |
|---|--:|--:|--:|--:|--:|--:|--:|
| girard/freehand [no meter] · gemma4:latest | 12 | +8.3 | [-16.7, +37.5] | 3 / 3 | 1.00 | – | +244% |
| girard/freehand [+verify line] · gemma4:latest | 12 | +16.7 | [-8.3, +41.7] | 4 / 2 | 0.69 | – | +145% |

By category (score):

| Category | girard/freehand [base] · gemma4:latest | girard/freehand [no meter] · gemma4:latest | girard/freehand [+verify line] · gemma4:latest |
|---|--:|--:|--:|
| bugfix | 90% | 70% | 80% |
| debugging | 25% | 0% | 0% |
| feature | 33% | 83% | 83% |
| multi-file | 0% | 100% | 100% |
| research | 0% | 0% | 50% |

## E5 execution limits (freehand, gemma4)

| Arm | Runs | Score | Cost / task | Cost / solved | Input (cached) | Output | Time / task | Turns | Tool calls | Edits | Errors |
|---|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|
| girard/freehand [120 s, 30K] · gemma4:latest | 14 | 57.1% ± 0.0 | $0.000 | $0.000 | 67K (90%) | 3.9K | 0.9 min | 7.9 | 6.8 | 0.0 | 0 |
| girard/freehand [600 s default] · gemma4:latest | 14 | 57.1% ± 0.0 | $0.000 | $0.000 | 37K (72%) | 2.2K | 0.8 min | 5.3 | 4.3 | 0.0 | 0 |
| girard/freehand [16K output] · gemma4:latest | 14 | 35.7% ± 10.1 | $0.000 | $0.000 | 17K (68%) | 2.7K | 0.8 min | 5.8 | 4.8 | 0.0 | 0 |
| girard/freehand [64K, no spill] · gemma4:latest | 14 | 57.1% ± 0.0 | $0.000 | $0.000 | 42K (78%) | 2.3K | 1.0 min | 5.4 | 4.4 | 0.0 | 0 |

Paired by task against **girard/freehand [120 s, 30K] · gemma4:latest** (per-task mean over rounds; Δ in points, 95% bootstrap CI; sign test on tasks that differ):

| Arm | Tasks | Δ score | 95% CI | Wins / losses | p | Δ cost | Δ input tokens |
|---|--:|--:|--:|--:|--:|--:|--:|
| girard/freehand [600 s default] · gemma4:latest | 7 | +0.0 | [-42.9, +42.9] | 2 / 2 | 1.00 | – | -44% |
| girard/freehand [16K output] · gemma4:latest | 7 | -21.4 | [-57.1, +7.1] | 1 / 3 | 0.62 | – | -74% |
| girard/freehand [64K, no spill] · gemma4:latest | 7 | +0.0 | [-28.6, +28.6] | 2 / 2 | 1.00 | – | -37% |

By category (score):

| Category | girard/freehand [120 s, 30K] · gemma4:latest | girard/freehand [600 s default] · gemma4:latest | girard/freehand [16K output] · gemma4:latest | girard/freehand [64K, no spill] · gemma4:latest |
|---|--:|--:|--:|--:|
| data | 100% | 100% | 50% | 100% |
| debugging | 50% | 50% | 25% | 50% |
| long-running | 75% | 50% | 75% | 100% |
| research | 25% | 50% | 0% | 0% |
<!-- girard-bench:end -->
