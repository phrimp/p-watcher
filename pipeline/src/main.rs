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
            let options = WorkOptions {
                stage,
                poll: Duration::from_secs(poll_seconds),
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
            let reset = replay(&Pipeline::with_config(config_dir)?, &pool, &range, &SystemClock).await?;
            println!("observe-pipeline: replay from {stage}: {reset} items reset");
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
