//! `observe-pipeline`: the pipeline's workers and operator commands
//! (docs/specs/pipeline-rust.md, "Program and modules"). Logs are JSON on stdout.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use chrono::{DateTime, Utc};
use clap::{Parser, Subcommand};
use observe_pipeline::Pipeline;
use observe_pipeline::clock::SystemClock;
use observe_pipeline::db::connect_from_env;
use observe_pipeline::replay::{ReplayRange, replay};
use observe_pipeline::schema::check_schema;
use observe_pipeline::work::{WorkOptions, work};
use observe_pipeline::{batch, review, rule_store};
use tokio::sync::watch;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(
    name = "observe-pipeline",
    about = "The observe pipeline: inbox items → read model"
)]
struct Cli {
    /// The configuration folder (normalizer.yaml and the tables it names).
    #[arg(long, global = true, default_value = "/app/config")]
    config_dir: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum ReviewAction {
    /// The open questions, oldest first.
    List {
        #[arg(long, default_value = "understand")]
        task: String,
        #[arg(long, default_value_t = 20)]
        limit: i64,
    },
    /// One question: what the item says, and an answer to fill in.
    Show { id: i64 },
    /// Answer a question: the answer as JSON (`--json` or `--file`), checked against the task.
    Answer {
        id: i64,
        /// Who answers (stored as human:<name>).
        #[arg(long)]
        by: String,
        #[arg(long, conflicts_with = "file")]
        json: Option<String>,
        #[arg(long)]
        file: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum BatchAction {
    /// Read the answers of the batches that have ended and run their replays.
    Collect,
    /// The batches sent, newest first.
    List {
        #[arg(long, default_value_t = 20)]
        limit: i64,
    },
}

#[derive(Subcommand)]
enum LlmAction {
    /// Calls, outcomes, tokens and cost per day (Ho Chi Minh City days), task and model.
    Usage {
        #[arg(long, default_value_t = 7, value_parser = clap::value_parser!(i32).range(1..))]
        days: i32,
    },
    /// The golden set through the live API for the understand task: accuracy against the
    /// labels, cost and latency. Spends credit: without --yes it only shows the estimate.
    Eval {
        /// Instead of llm.yaml's model (it needs prices there).
        #[arg(long)]
        model: Option<String>,
        /// Instead of llm.yaml's effort.
        #[arg(long)]
        effort: Option<String>,
        /// Instead of llm.yaml's prompt version (config/prompts/understand/<version>.md).
        #[arg(long)]
        prompt: Option<String>,
        /// Only this many items, spread over the set.
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
        sample: Option<u64>,
        /// Only the items a person checked.
        #[arg(long)]
        only_checked: bool,
        /// Calls in flight at once.
        #[arg(long, default_value_t = 4, value_parser = clap::value_parser!(u64).range(1..=16))]
        concurrency: u64,
        /// Spend the credit: run after showing the estimate.
        #[arg(long)]
        yes: bool,
        /// Also write the report (Markdown) here, e.g. /app/reports/<name>.md (docs/evals/).
        #[arg(long)]
        report: Option<PathBuf>,
        /// Also write each public item's label and answer here (JSON Lines), for checking
        /// the golden set.
        #[arg(long)]
        answers: Option<PathBuf>,
        /// The committed corpus.
        #[arg(long, default_value = "/app/corpus")]
        corpus: PathBuf,
        /// The local (private) corpus; skipped when absent.
        #[arg(long, default_value = "/app/corpus-local")]
        corpus_local: PathBuf,
    },
}

#[derive(Subcommand)]
enum PlacesAction {
    /// One live Text Search (as the resolver asks it), written as a recording in the
    /// corpus's format: {query, captured_at, request{url, field_mask, body}, status_code,
    /// response}. Spends one Places call.
    Record {
        /// The place as a mention names it.
        place: String,
        /// The district the mention gives with it.
        #[arg(long, default_value = "")]
        district: String,
        /// Where to write it, e.g. /app/reports/<name>.json (docs/evals/); then move it to
        /// corpus/places/ with a manifest entry.
        #[arg(long)]
        out: PathBuf,
    },
}

#[derive(Subcommand)]
enum RulesAction {
    /// Load hand-written rule files (config/rules/*.yaml): loading approves them.
    Load {
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
    /// Every rule: state, version, scope, confidence, times applied.
    List,
    /// One rule as stored.
    Show { id: String },
    /// Stop a rule from acting.
    Retire { id: String },
    /// Propose rules from repeated LLM and person answers (the LLM's write_rule task),
    /// validate them on their examples and the golden set, and put those that pass in
    /// shadow.
    Learn {
        /// The committed corpus (its golden set).
        #[arg(long, default_value = "/app/corpus")]
        corpus: PathBuf,
        /// The local (private) corpus; skipped when absent.
        #[arg(long, default_value = "/app/corpus-local")]
        corpus_local: PathBuf,
    },
    /// Make a shadow rule active (a person's approval), once its trial reached the bar.
    Approve {
        id: String,
        /// Who approves: human:<name>.
        #[arg(long)]
        by: String,
        /// Approve before the trial reached the bar.
        #[arg(long)]
        force: bool,
    },
    /// Retire a candidate or shadow rule.
    Reject {
        id: String,
        #[arg(long)]
        by: String,
        #[arg(long)]
        reason: String,
    },
}

#[derive(Subcommand)]
enum Command {
    /// Run intake and the stage workers until stopped (SIGTERM or Ctrl-C).
    Work {
        /// Run only this stage's worker (and intake).
        #[arg(long)]
        stage: Option<String>,
        /// Seconds to wait when there is nothing to do.
        #[arg(long, default_value_t = 5)]
        poll_seconds: u64,
    },
    /// Reset items first seen in a time range back to a stage's input state.
    Replay {
        /// The stage to run again (and every stage after it).
        #[arg(long)]
        stage: String,
        /// Only this source (default: every source).
        #[arg(long)]
        source: Option<String>,
        /// Inbox rows first seen at or after this time (RFC 3339, e.g. 2026-11-09T00:00:00Z).
        #[arg(long)]
        since: DateTime<Utc>,
        /// …and before this time (default: now).
        #[arg(long)]
        until: Option<DateTime<Utc>>,
        /// Why: kept in the replay log.
        #[arg(long)]
        reason: String,
        /// Send the LLM questions through the Message Batches API first (understand only):
        /// the items are reset when `batch collect` finds the answers.
        #[arg(long)]
        batch: bool,
    },
    /// Batch replays sent with `replay --batch`.
    Batch {
        #[command(subcommand)]
        action: BatchAction,
    },
    /// The LLM's calls and cost.
    Llm {
        #[command(subcommand)]
        action: LlmAction,
    },
    /// Places Text Search, as the place resolver uses it.
    Places {
        #[command(subcommand)]
        action: PlacesAction,
    },
    /// The human review queue: questions the pipeline couldn't decide.
    Review {
        #[command(subcommand)]
        action: ReviewAction,
    },
    /// The decision engine's rules.
    Rules {
        #[command(subcommand)]
        action: RulesAction,
    },
    /// Per-source figures: accepted share and quarantine reasons.
    Metrics {
        /// Days to cover, today included (Ho Chi Minh City days); at least 1.
        #[arg(long, default_value_t = 7, value_parser = clap::value_parser!(i32).range(1..))]
        days: i32,
    },
    /// Exit 0 when the database is reachable and migrated far enough (container health check).
    Health,
}

fn main() -> ExitCode {
    // RUST_LOG sets the log filter. Unset: info. Set but invalid: info, and say so below.
    let (filter, bad_filter) = match std::env::var_os("RUST_LOG") {
        None => (EnvFilter::new("info"), None),
        Some(_) => match EnvFilter::try_from_default_env() {
            Ok(filter) => (filter, None),
            Err(err) => (EnvFilter::new("info"), Some(err)),
        },
    };
    tracing_subscriber::fmt().json().with_env_filter(filter).init();
    if let Some(err) = bad_filter {
        tracing::warn!(%err, "RUST_LOG is not a valid log filter; logging at info instead");
    }
    let cli = Cli::parse();
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(err) => {
            tracing::error!(%err, "cannot start the async runtime");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run(cli.command, &cli.config_dir)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            tracing::error!(error = format!("{err:#}"), "observe-pipeline failed");
            ExitCode::FAILURE
        }
    }
}

/// The understand stage on its own, as the workers load it (for batch replays).
fn understand_stage(config_dir: &Path) -> anyhow::Result<observe_pipeline::stages::Understand> {
    Ok(observe_pipeline::stages::Understand::load(
        &config_dir.join("engine.yaml"),
        &config_dir.join("sources.yaml"),
        &config_dir.join("llm.yaml"),
    )?)
}

async fn run(command: Command, config_dir: &Path) -> anyhow::Result<()> {
    match command {
        Command::Work { stage, poll_seconds } => {
            let pool = connect_from_env(16).await?;
            check_schema(&pool).await?;
            let (stop, shutdown) = watch::channel(false);
            tokio::spawn(async move {
                wait_for_stop_signal().await;
                tracing::info!("stop signal received: finishing the items in hand");
                if stop.send(true).is_err() {
                    tracing::warn!("workers already gone when the stop signal arrived");
                }
            });
            // Signals and context requests run with the full set of workers, not with one
            // stage alone.
            let (signals, context) = match stage {
                None => (
                    Some(observe_pipeline::signals::SignalSettings::from_file(
                        &config_dir.join("signals.yaml"),
                    )?),
                    Some(observe_pipeline::context::ContextSettings::from_file(
                        &config_dir.join("context.yaml"),
                    )?),
                ),
                Some(_) => (None, None),
            };
            let options = WorkOptions {
                stage,
                poll: Duration::from_secs(poll_seconds),
                signals,
                context,
            };
            tracing::info!("pipeline workers starting");
            work(
                Arc::new(Pipeline::with_config(config_dir)?),
                pool,
                Arc::new(SystemClock),
                options,
                shutdown,
            )
            .await?;
            tracing::info!("pipeline workers stopped");
            Ok(())
        }
        Command::Replay {
            stage,
            source,
            since,
            until,
            reason,
            batch,
        } => {
            let pool = connect_from_env(2).await?;
            check_schema(&pool).await?;
            let range = ReplayRange {
                stage: &stage,
                source_id: source.as_deref(),
                since,
                until,
                reason: &reason,
            };
            let pipeline = Pipeline::with_config(config_dir)?;
            if !batch {
                // Allowed (a rule fix can't wait for a batch): said, so it's a choice.
                let items = observe_pipeline::replay::items(&pipeline, &pool, &range).await?;
                for (id, n) in batch::waiting(&pool, &items).await? {
                    eprintln!(
                        "observe-pipeline: warning: {n} of these items are in batch {id}, not collected yet: \
                         they will be asked live now; collecting it resets them again, and its answers are \
                         used only where no sure live answer was given"
                    );
                }
                let reset = replay(&pipeline, &pool, &range, &SystemClock).await?;
                println!("observe-pipeline: replay from {stage}: {reset} items reset");
                return Ok(());
            }
            let understand = understand_stage(config_dir)?;
            let client = observe_pipeline::llm::ClaudeClient::new().context("the HTTP client")?;
            match batch::submit(&pipeline, &understand, &pool, &client, &range, &SystemClock).await? {
                batch::Submitted::Sent { batch_id, requests } => println!(
                    "observe-pipeline: batch {batch_id} sent with {requests} questions; \
                     run `observe-pipeline batch collect` to replay once it has ended"
                ),
                batch::Submitted::Replayed { reset } => println!(
                    "observe-pipeline: no item needs the LLM; replay from {stage}: {reset} items reset"
                ),
            }
            Ok(())
        }
        Command::Batch { action } => {
            let pool = connect_from_env(2).await?;
            check_schema(&pool).await?;
            match action {
                BatchAction::Collect => {
                    let pipeline = Pipeline::with_config(config_dir)?;
                    let client = observe_pipeline::llm::ClaudeClient::new().context("the HTTP client")?;
                    let llm_yaml = config_dir.join("llm.yaml");
                    let collected =
                        batch::collect(&pipeline, &llm_yaml, &pool, &client, &SystemClock).await?;
                    if collected.is_empty() {
                        println!("observe-pipeline: no batch waiting");
                    }
                    let mut failed = 0;
                    for c in collected {
                        match c {
                            batch::Collected::Waiting { batch_id, status } => {
                                println!("{batch_id}: {status}")
                            }
                            batch::Collected::Replayed {
                                batch_id,
                                answers,
                                reset,
                            } => println!("{batch_id}: {answers} answers read; {reset} items reset"),
                            batch::Collected::Failed { batch_id, error } => {
                                failed += 1;
                                eprintln!("{batch_id}: not collected: {error}")
                            }
                        }
                    }
                    anyhow::ensure!(
                        failed == 0,
                        "{failed} batches not collected (tried again on the next collect)"
                    );
                }
                BatchAction::List { limit } => {
                    for row in batch::list(&pool, limit).await? {
                        println!("{row}");
                    }
                }
            }
            Ok(())
        }
        Command::Review { action } => {
            let pool = connect_from_env(2).await?;
            check_schema(&pool).await?;
            match action {
                ReviewAction::List { task, limit } => {
                    for q in review::open(&pool, &task, limit).await? {
                        let text = q.input["title"]
                            .as_str()
                            .filter(|t| !t.is_empty())
                            .or(q.input["text"].as_str());
                        let preview: String = text.unwrap_or("").chars().take(80).collect();
                        println!(
                            "{} {} {} {} | {preview}",
                            q.id,
                            q.task,
                            q.input["source_id"].as_str().unwrap_or("?"),
                            q.reason
                        );
                    }
                }
                ReviewAction::Show { id } => {
                    let q = review::get(&pool, id).await?;
                    let template = serde_json::json!({
                        "category": "one of: incident traffic utilities notice weather infrastructure community other",
                        "summary": "one sentence",
                        "mentions": [{"place": "the place as written", "role": "site | area | segment_start | segment_end | reference", "district": ""}],
                        "status": "info | planned | ongoing | resolved",
                        "needs_location": false
                    });
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "id": q.id, "task": q.task, "reason": q.reason, "signature": q.signature, "item": q.input,
                            "answer_template": template,
                        }))?
                    );
                }
                ReviewAction::Answer { id, by, json, file } => {
                    anyhow::ensure!(!by.trim().is_empty(), "--by needs your name");
                    let text = match (json, file) {
                        (Some(json), None) => json,
                        (None, Some(file)) => std::fs::read_to_string(&file)
                            .with_context(|| format!("reading {}", file.display()))?,
                        _ => anyhow::bail!("give the answer with --json or --file"),
                    };
                    let answer: serde_json::Value =
                        serde_json::from_str(&text).context("the answer is not JSON")?;
                    review::answer(
                        &pool,
                        id,
                        &answer,
                        &format!("human:{}", by.trim()),
                        chrono::Utc::now(),
                    )
                    .await?;
                    println!("observe-pipeline: question {id} answered; the item goes on");
                }
            }
            Ok(())
        }
        Command::Llm {
            action: LlmAction::Usage { days },
        } => {
            let pool = connect_from_env(2).await?;
            check_schema(&pool).await?;
            let rows = observe_pipeline::metrics::llm_usage(&pool, days).await?;
            print!("{}", observe_pipeline::metrics::render_llm_usage(&rows));
            Ok(())
        }
        Command::Llm {
            action:
                LlmAction::Eval {
                    model,
                    effort,
                    prompt,
                    sample,
                    only_checked,
                    concurrency,
                    yes,
                    report,
                    answers,
                    corpus,
                    corpus_local,
                },
        } => {
            let pool = connect_from_env(4).await?;
            check_schema(&pool).await?;
            let client = observe_pipeline::llm::ClaudeClient::new().context("the HTTP client")?;
            let options = observe_pipeline::eval::EvalOptions {
                model,
                effort,
                prompt,
                // Can't fail where the pipeline runs (64-bit): a sample past usize::MAX
                // means every item anyway, and clap keeps concurrency within 1..=16.
                sample: sample.map(|n| usize::try_from(n).unwrap_or(usize::MAX)),
                only_checked,
                concurrency: usize::try_from(concurrency).unwrap_or(1),
            };
            let corpora = observe_pipeline::eval::Corpora {
                public: corpus,
                private: Some(corpus_local),
            };
            let outcome = observe_pipeline::eval::command(
                &pool,
                &client,
                config_dir,
                &corpora,
                &options,
                yes,
                Utc::now(),
            )
            .await?;
            match outcome {
                observe_pipeline::eval::Outcome::Estimated(estimate) => {
                    println!("observe-pipeline: llm eval would call the API for {estimate}");
                    println!("observe-pipeline: run it again with --yes to spend the credit");
                }
                observe_pipeline::eval::Outcome::Ran(estimate, result) => {
                    println!("observe-pipeline: estimated {estimate}");
                    let markdown = result.markdown();
                    print!("{markdown}");
                    if let Some(path) = report {
                        std::fs::write(&path, &markdown)
                            .with_context(|| format!("cannot write the report to {}", path.display()))?;
                        println!("observe-pipeline: report written to {}", path.display());
                    }
                    if let Some(path) = answers {
                        let lines: String = result.answers.iter().map(|a| format!("{a}\n")).collect();
                        std::fs::write(&path, lines)
                            .with_context(|| format!("cannot write the answers to {}", path.display()))?;
                        println!("observe-pipeline: answers written to {}", path.display());
                    }
                }
            }
            Ok(())
        }
        Command::Places {
            action: PlacesAction::Record { place, district, out },
        } => {
            let settings =
                observe_pipeline::places::PlacesSettings::from_file(&config_dir.join("places.yaml"))?;
            let client = observe_pipeline::places::PlacesClient::from_env(&settings)?;
            let query = settings.query(&place, &district);
            let response = client.search(&settings, &query).await?;
            let recording = serde_json::json!({
                "query": place,
                "captured_at": Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                "request": {
                    "url": format!("{}{}", settings.api_url, observe_pipeline::places::SEARCH_PATH),
                    "field_mask": observe_pipeline::places::FIELD_MASK,
                    "body": settings.request_body(&query),
                },
                "status_code": 200,
                "response": response,
            });
            let text = serde_json::to_string_pretty(&recording).context("encoding the recording")?;
            std::fs::write(&out, text).with_context(|| format!("cannot write {}", out.display()))?;
            let found = observe_pipeline::places::candidates(&response);
            println!(
                "observe-pipeline: {} candidates for {query:?}, written to {}",
                found.len(),
                out.display()
            );
            for c in &found {
                println!("  {} | {} | {}", c.name, c.address, c.types.join(", "));
            }
            Ok(())
        }
        Command::Rules { action } => {
            let pool = connect_from_env(2).await?;
            check_schema(&pool).await?;
            match action {
                RulesAction::Load { files } => {
                    for file in files {
                        let loaded = rule_store::load_file(&pool, &file, chrono::Utc::now()).await?;
                        println!(
                            "observe-pipeline: {}: {} added, {} updated, {} unchanged",
                            file.display(),
                            loaded.added,
                            loaded.updated,
                            loaded.unchanged
                        );
                    }
                }
                RulesAction::List => {
                    for line in rule_store::list(&pool).await? {
                        println!("{line}");
                    }
                    let engine =
                        observe_pipeline::engine::EngineSettings::from_file(&config_dir.join("engine.yaml"))?;
                    let ready = rule_store::ready(
                        &pool,
                        engine.learning.shadow_items,
                        engine.learning.shadow_agreement,
                    )
                    .await?;
                    if !ready.is_empty() {
                        println!(
                            "ready for approval (rules approve <id> --by human:<name>): {}",
                            ready.join(", ")
                        );
                    }
                }
                RulesAction::Show { id } => println!(
                    "{}",
                    serde_json::to_string_pretty(&rule_store::show(&pool, &id).await?)?
                ),
                RulesAction::Retire { id } => {
                    rule_store::retire(&pool, &id, chrono::Utc::now()).await?;
                    println!("observe-pipeline: rule {id} retired");
                }
                RulesAction::Learn { corpus, corpus_local } => {
                    let engine =
                        observe_pipeline::engine::EngineSettings::from_file(&config_dir.join("engine.yaml"))?;
                    let normalizer = observe_pipeline::normalize::Normalizer::from_file(
                        &config_dir.join("normalizer.yaml"),
                    )?;
                    let sources_path = config_dir.join("sources.yaml");
                    let registry = observe_pipeline::sources::Registry::from_bytes(
                        &sources_path,
                        std::fs::read(&sources_path).with_context(|| sources_path.display().to_string())?,
                    )?;
                    let mut golden = observe_pipeline::eval::load_golden(&corpus, false)?;
                    golden.extend(observe_pipeline::eval::load_golden(&corpus_local, true)?);
                    let inputs = observe_pipeline::learner::golden_inputs(&golden, &normalizer, &registry);
                    let llm = observe_pipeline::llm::LlmConfig::new(&config_dir.join("llm.yaml"));
                    let report = observe_pipeline::learner::learn(
                        &pool,
                        &engine.learning,
                        &llm,
                        &registry,
                        &inputs,
                        chrono::Utc::now(),
                    )
                    .await?;
                    if report.is_empty() {
                        println!("observe-pipeline: no group of answers is ready for a rule");
                    }
                    for (signature, outcome) in report {
                        println!("{signature}: {outcome:?}");
                    }
                }
                RulesAction::Approve { id, by, force } => {
                    let engine =
                        observe_pipeline::engine::EngineSettings::from_file(&config_dir.join("engine.yaml"))?;
                    let bar = (engine.learning.shadow_items, engine.learning.shadow_agreement);
                    rule_store::approve(&pool, &id, &by, bar, force, chrono::Utc::now()).await?;
                    println!("observe-pipeline: rule {id} approved: active");
                }
                RulesAction::Reject { id, by, reason } => {
                    rule_store::reject(&pool, &id, &by, &reason, chrono::Utc::now()).await?;
                    println!("observe-pipeline: rule {id} rejected: retired");
                }
            }
            Ok(())
        }
        Command::Metrics { days } => {
            let pool = connect_from_env(2).await?;
            check_schema(&pool).await?;
            let figures = observe_pipeline::metrics::source_figures(&pool, days).await?;
            print!("{}", observe_pipeline::metrics::render(&figures, days));
            Ok(())
        }
        Command::Health => {
            let pool = connect_from_env(1).await?;
            check_schema(&pool).await.context("health check")?;
            Ok(())
        }
    }
}

/// Returns when SIGTERM or Ctrl-C arrives. A signal it can't listen for is logged and
/// never counts as a stop; with neither, it waits forever (the container's stop then ends
/// with SIGKILL after its grace period).
async fn wait_for_stop_signal() {
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut terminate) => {
                if terminate.recv().await.is_none() {
                    tracing::error!("the SIGTERM listener closed; SIGTERM no longer stops the workers");
                    std::future::pending::<()>().await;
                }
            }
            Err(err) => {
                tracing::error!(%err, "cannot listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    let ctrl_c = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::error!(%err, "cannot listen for Ctrl-C");
            std::future::pending::<()>().await;
        }
    };
    tokio::select! {
        () = terminate => {}
        () = ctrl_c => {}
    }
}
