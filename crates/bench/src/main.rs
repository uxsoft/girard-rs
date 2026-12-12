//! `girard-bench`: a benchmark for coding-agent harnesses. It runs the
//! tasks in `bench/tasks` with Girard's own harness, Claude Code or Codex
//! on the same model of the same provider (through Girard's gateway), checks
//! each with its hidden test, and reports score, tokens, cost and time.
//! See `bench/README.md`.

mod report;
mod run;
mod smoke;
mod tasks;

use std::{path::PathBuf, sync::Arc};

use agent_core::{Binding, HarnessKind};
use anyhow::{Context as _, Result, bail};
use clap::{Parser, Subcommand};
use futures::StreamExt as _;

#[derive(Parser)]
#[command(
    name = "girard-bench",
    about = "Benchmark Girard's harness against Claude Code and Codex"
)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(clap::Args, Clone)]
struct RunArgs {
    /// The experiment's name, grouping arms in the report.
    #[arg(long, default_value = "adhoc")]
    exp: String,
    /// girard, claude-code or codex.
    #[arg(long, default_value = "girard")]
    harness: String,
    /// A Girard provider id: copilot, an endpoint's id, ollama, ...
    #[arg(long, default_value = "copilot")]
    provider: String,
    #[arg(long)]
    model: String,
    #[arg(long)]
    effort: Option<String>,
    /// Girard's harness profile: auto, freehand or guided.
    #[arg(long, default_value = "auto")]
    profile: String,
    /// A label for this arm's variant in the report.
    #[arg(long, default_value = "")]
    variant: String,
    /// Girard's harness's knobs as JSON (see girard_harness::Overrides).
    #[arg(long)]
    overrides: Option<String>,
    #[arg(long, default_value_t = 1)]
    rounds: u32,
    /// Comma-separated task ids, categories or tags; all by default.
    #[arg(long)]
    tasks: Option<String>,
    /// Stop before running when the estimate passes this many premium
    /// requests (Copilot).
    #[arg(long)]
    max_premium: Option<f64>,
    /// Skip the runs this arm already has in results.jsonl, to finish an
    /// interrupted run.
    #[arg(long)]
    resume: bool,
    /// Runs at once.
    #[arg(long, default_value_t = 1)]
    jobs: usize,
    /// Where results.jsonl goes.
    #[arg(long, default_value = "target/bench")]
    out: PathBuf,
    /// Run the agent's commands in this running container (podman or
    /// docker exec), at the same paths.
    #[arg(long)]
    container: Option<String>,
    #[arg(long, default_value = "podman")]
    container_runtime: PathBuf,
}

#[derive(Subcommand)]
enum Cmd {
    /// Checks every task fails as it starts and passes with its solution.
    Validate {
        #[arg(long)]
        tasks: Option<String>,
    },
    /// Runs tasks with a scripted model that applies each task's solution:
    /// checks the runner without spending quota.
    Smoke {
        #[arg(long, default_value = "py-paginate,js-emitter,sh-log-needle")]
        tasks: String,
        #[arg(long, default_value = "target/bench-smoke")]
        out: PathBuf,
    },
    /// Runs an arm of an experiment.
    Run(RunArgs),
    /// Runs one instruction in a folder (or container), for Harbor's
    /// adapter; prints the run's record as JSON.
    Exec {
        #[command(flatten)]
        args: RunArgs,
        #[arg(long)]
        instruction: String,
        #[arg(long)]
        cwd: PathBuf,
        #[arg(long, default_value_t = 3600)]
        timeout_s: u64,
    },
    /// Writes docs/benchmarks.md from the results.
    Report {
        #[arg(long, default_value = "target/bench")]
        out: PathBuf,
        #[arg(long, default_value = "docs/benchmarks.md")]
        doc: PathBuf,
    },
}

fn data_dir() -> PathBuf {
    std::env::var_os("GIRARD_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::home_dir().unwrap_or_default().join(".girard"))
}

fn harness_kind(name: &str) -> Result<HarnessKind> {
    HarnessKind::from_id(name)
        .or(match name {
            "claude" => Some(HarnessKind::ClaudeCode),
            "copilot" => Some(HarnessKind::CopilotCli),
            _ => None,
        })
        .with_context(|| format!("unknown harness {name}"))
}

/// Connects the provider, starts the gateway, and works out how the
/// harness reaches the model.
async fn arm(args: &RunArgs) -> Result<(run::Arm, model_gateway::GatewayHandle)> {
    let harness = harness_kind(&args.harness)?;
    let registry = providers::Registry::load(&data_dir().join("providers.json"));
    let provider = registry.get(&args.provider).with_context(|| {
        format!(
            "no provider {} (see Girard's Settings → Providers)",
            args.provider
        )
    })?;
    let conn = provider
        .connect()
        .await?
        .with_context(|| format!("{} isn't signed in", provider.name()))?;
    let gateway = model_gateway::start().await?;
    if let Some(upstream) = &conn.upstream {
        gateway.set_upstream(provider.id(), upstream.clone());
    }
    girard_harness::set_model_client(gateway.client());
    let (binding, env) = providers::launch(
        harness,
        provider.as_ref(),
        &conn,
        Some(&gateway),
        Some(&args.model),
    )?;
    let multiplier = conn
        .models
        .iter()
        .find(|m| m.id == args.model)
        .and_then(|m| m.multiplier)
        .unwrap_or(1.);
    let container = args
        .container
        .clone()
        .map(|c| agent_core::container::ContainerExec {
            podman: args.container_runtime.clone(),
            container: c,
        });
    Ok((
        run::Arm {
            harness,
            binding,
            env,
            model: args.model.clone(),
            models: conn.models.clone(),
            effort: args.effort.clone(),
            profile: args.profile.clone(),
            variant: args.variant.clone(),
            overrides: args.overrides.clone(),
            multiplier,
            container,
        },
        gateway,
    ))
}

async fn run_arm(arm: Arc<run::Arm>, args: &RunArgs, tasks: Vec<tasks::Task>) -> Result<()> {
    let mut runs: Vec<(tasks::Task, u32)> = (1..=args.rounds)
        .flat_map(|round| tasks.iter().cloned().map(move |t| (t, round)))
        .collect();
    if args.resume {
        let done: Vec<run::Row> = read_rows(&args.out).unwrap_or_default();
        runs.retain(|(task, round)| {
            !done.iter().any(|r| {
                r.exp == args.exp
                    && r.task == task.id
                    && r.round == *round
                    && r.harness == arm.harness.id()
                    && r.profile == arm.profile
                    && r.variant == arm.variant
                    && r.model == arm.model
            })
        });
    }
    let estimate = runs.len() as f64 * arm.multiplier;
    eprintln!(
        "{} runs of {} on {} · about {estimate:.0} premium requests if billed per prompt",
        runs.len(),
        arm.harness.label(),
        arm.model
    );
    if let Some(max) = args.max_premium
        && estimate > max
    {
        bail!("that's more than --max-premium {max}");
    }
    let scratch = tempfile::tempdir()?;
    let scratch_path = scratch.path().to_path_buf();
    let out = args.out.clone();
    let exp = args.exp.clone();
    let mut done = futures::stream::iter(runs)
        .map(|(task, round)| {
            let arm = arm.clone();
            let scratch = scratch_path.clone();
            let exp = exp.clone();
            async move { run::run_task(&arm, &task, round, &exp, &scratch).await }
        })
        .buffer_unordered(args.jobs.max(1));
    while let Some(row) = done.next().await {
        eprintln!(
            "{} r{} {} · {:.0}s · {}K in · ${:.3}{}",
            row.task,
            row.round,
            if row.score > 0. { "PASS" } else { "fail" },
            row.wall_s,
            (row.input + row.cached + row.cache_write) / 1000,
            row.cost,
            row.error
                .as_deref()
                .map(|e| format!(" · {e}"))
                .unwrap_or_default()
        );
        run::append(&out, &row)?;
    }
    Ok(())
}

fn main() -> Result<()> {
    // A compiler wrapper of the shell this runs from (sccache) isn't the
    // tasks' business: their checks and agents build with plain cargo.
    // SAFETY: no other thread runs yet.
    unsafe { std::env::remove_var("RUSTC_WRAPPER") };
    tokio::runtime::Runtime::new()?.block_on(real_main())
}

async fn real_main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "warn,bench=info".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    providers::api_cost::set_cache_dir(data_dir().join("cache"));
    let _ = providers::api_cost::prices().await;
    let cli = Cli::parse();
    match cli.command {
        Cmd::Validate { tasks } => {
            let all = tasks::load(&tasks::tasks_dir(), tasks.as_deref())?;
            let mut failed = 0;
            for task in &all {
                match task.validate() {
                    Ok(()) => eprintln!("ok    {}", task.id),
                    Err(e) => {
                        failed += 1;
                        eprintln!("FAIL  {e:#}");
                    }
                }
            }
            if failed > 0 {
                bail!("{failed} of {} tasks failed validation", all.len());
            }
            eprintln!("all {} tasks valid", all.len());
        }
        Cmd::Smoke { tasks, out } => {
            let all = tasks::load(&tasks::tasks_dir(), Some(&tasks))?;
            let patches = all
                .iter()
                .map(|t| {
                    (
                        t.prompt.clone(),
                        t.dir
                            .join("solution.patch")
                            .canonicalize()
                            .unwrap_or_default(),
                    )
                })
                .collect();
            let base = smoke::serve(patches).await?;
            let gateway = model_gateway::start().await?;
            gateway.set_upstream(
                "smoke",
                Arc::new(model_gateway::OpenAiUpstream::new(
                    &base,
                    "",
                    vec![model_gateway::UpstreamModel::new(
                        "claude-smoke",
                        &[model_gateway::MESSAGES_PATH],
                    )],
                )),
            );
            girard_harness::set_model_client(gateway.client());
            let arm = Arc::new(run::Arm {
                harness: HarnessKind::Girard,
                binding: Binding::InProcess {
                    provider_id: "smoke".into(),
                    provider_name: "Smoke".into(),
                    small_model: None,
                },
                env: Vec::new(),
                model: "claude-smoke".into(),
                models: Vec::new(),
                effort: None,
                profile: "freehand".into(),
                variant: String::new(),
                overrides: None,
                multiplier: 0.,
                container: None,
            });
            let args = RunArgs {
                exp: "smoke".into(),
                harness: "girard".into(),
                provider: "smoke".into(),
                model: "claude-smoke".into(),
                effort: None,
                profile: "freehand".into(),
                variant: String::new(),
                overrides: None,
                rounds: 1,
                tasks: None,
                max_premium: None,
                resume: false,
                jobs: 2,
                out: out.clone(),
                container: None,
                container_runtime: "podman".into(),
            };
            let _ = std::fs::remove_file(run::results_path(&out));
            run_arm(arm, &args, all).await?;
            let rows = read_rows(&out)?;
            let passed = rows.iter().filter(|r| r.score > 0.).count();
            std::fs::write(out.join("report.md"), report::render(&rows))?;
            eprintln!(
                "smoke: {passed}/{} passed; report in {}",
                rows.len(),
                out.join("report.md").display()
            );
            if passed != rows.len() {
                bail!("the smoke run failed");
            }
        }
        Cmd::Run(args) => {
            let all = tasks::load(&tasks::tasks_dir(), args.tasks.as_deref())?;
            let (arm, _gateway) = arm(&args).await?;
            run_arm(Arc::new(arm), &args, all).await?;
        }
        Cmd::Exec {
            args,
            instruction,
            cwd,
            timeout_s,
        } => {
            let (arm, _gateway) = arm(&args).await?;
            let task = tasks::Task {
                id: "exec".into(),
                category: "external".into(),
                timeout_s,
                tags: Vec::new(),
                prompt: instruction,
                dir: PathBuf::new(),
            };
            let row = run::exec(&arm, &task, &cwd, &args.exp).await;
            println!("{}", serde_json::to_string(&row)?);
        }
        Cmd::Report { out, doc } => {
            let rows = read_rows(&out)?;
            let generated = report::render(&rows);
            // Keep what was written around the generated tables.
            let text = match std::fs::read_to_string(&doc) {
                Ok(old) => report::splice(&old, &generated),
                Err(_) => report::splice("", &generated),
            };
            std::fs::write(&doc, text)?;
            eprintln!("wrote {} from {} runs", doc.display(), rows.len());
        }
    }
    Ok(())
}

fn read_rows(out: &std::path::Path) -> Result<Vec<run::Row>> {
    let text = std::fs::read_to_string(run::results_path(out))
        .with_context(|| format!("no results in {}", out.display()))?;
    Ok(text
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect())
}
