//! The long-running workers (`observe-pipeline work`): intake plus one worker per stage,
//! each polling for ready items, until the shutdown signal. A worker finishes the item in
//! hand before it stops. Database errors are logged and retried with a growing pause (up to
//! a minute), so a database restart pauses the pipeline instead of ending it.
//!
//! A worker that ends without a shutdown (a panic outside a stage's own code, which the
//! runner can't contain) stops every other worker and makes `work` return an error, so the
//! process exits and the container's restart policy starts it again, rather than leaving
//! one stage silently dead in a process that looks healthy.

use std::sync::Arc;
use std::time::Duration;

use sqlx::PgPool;
use tokio::sync::watch;
use tokio::task::JoinSet;

use crate::clock::Clock;
use crate::intake::intake;
use crate::runner::{Pipeline, PipelineError};

pub struct WorkOptions {
    /// Only this stage (and intake); `None`: every stage.
    pub stage: Option<String>,
    /// Pause when there's nothing to do.
    pub poll: Duration,
    /// Signals (heat, hot areas, `hot_until`) every `interval_seconds`; `None`: not here.
    pub signals: Option<crate::signals::SignalSettings>,
    /// Context requests and answers every `interval_seconds`; `None`: not here.
    pub context: Option<crate::context::ContextSettings>,
}

#[derive(Debug, thiserror::Error)]
pub enum WorkError {
    #[error(transparent)]
    Pipeline(#[from] PipelineError),
    #[error("the {worker} worker stopped unexpectedly: {reason}")]
    WorkerDied { worker: String, reason: String },
}

const MAX_ERROR_PAUSE: Duration = Duration::from_secs(60);

pub async fn work(
    pipeline: Arc<Pipeline>,
    pool: PgPool,
    clock: Arc<dyn Clock>,
    options: WorkOptions,
    shutdown: watch::Receiver<bool>,
) -> Result<(), WorkError> {
    let stages: Vec<String> = match &options.stage {
        Some(name) => vec![pipeline.stage(name)?.name().to_string()],
        None => pipeline.stages().iter().map(|s| s.name().to_string()).collect(),
    };
    let mut tasks: JoinSet<String> = JoinSet::new();
    let mut names = std::collections::HashMap::new();
    {
        let (pool, clock, mut shutdown) = (pool.clone(), clock.clone(), shutdown.clone());
        let poll = options.poll;
        let handle = tasks.spawn(async move {
            let mut errors = 0u32;
            while !*shutdown.borrow() {
                let pause_for = match intake(&pool, clock.as_ref()).await {
                    Ok(added) => {
                        errors = 0;
                        if added > 0 {
                            tracing::info!(added, "intake");
                        }
                        poll
                    }
                    Err(err) => {
                        errors += 1;
                        tracing::error!(%err, errors, "intake failed");
                        error_pause(poll, errors)
                    }
                };
                if pause(pause_for, &mut shutdown).await {
                    break;
                }
            }
            "intake".to_string()
        });
        names.insert(handle.id(), "intake".to_string());
    }
    if let Some(settings) = options.signals.clone() {
        let interval = Duration::from_secs(settings.interval_seconds);
        let (pool, clock) = (pool.clone(), clock.clone());
        let handle = spawn_periodic(
            &mut tasks,
            "signals",
            interval,
            options.poll,
            shutdown.clone(),
            move || {
                let (pool, clock, settings) = (pool.clone(), clock.clone(), settings.clone());
                async move {
                    let tick = crate::signals::tick(&pool, &settings, clock.now()).await?;
                    if !tick.hot.is_empty() {
                        tracing::info!(
                            hot = tick.hot.len(),
                            sources = tick.sources.len(),
                            "signals: hot areas"
                        );
                    }
                    Ok(())
                }
            },
        );
        names.insert(handle, "signals".to_string());
    }
    if let Some(settings) = options.context.clone() {
        let interval = Duration::from_secs(settings.interval_seconds);
        let (pool, clock) = (pool.clone(), clock.clone());
        let handle = spawn_periodic(
            &mut tasks,
            "context",
            interval,
            options.poll,
            shutdown.clone(),
            move || {
                let (pool, clock, settings) = (pool.clone(), clock.clone(), settings.clone());
                async move {
                    let tick = crate::context::tick(&pool, &settings, clock.now()).await?;
                    if tick.requests + tick.answers + tick.settled > 0 {
                        tracing::info!(
                            requests = tick.requests,
                            answers = tick.answers,
                            settled = tick.settled,
                            "context requests"
                        );
                    }
                    Ok(())
                }
            },
        );
        names.insert(handle, "context".to_string());
    }
    for stage in stages {
        let (pipeline, pool, clock, mut shutdown) =
            (pipeline.clone(), pool.clone(), clock.clone(), shutdown.clone());
        let poll = options.poll;
        let name = stage.clone();
        let handle = tasks.spawn(async move {
            let mut errors = 0u32;
            while !*shutdown.borrow() {
                let pause_for = match pipeline.run_once(&pool, &stage, clock.as_ref()).await {
                    Ok(Some(_)) => {
                        errors = 0;
                        continue;
                    }
                    Ok(None) => {
                        errors = 0;
                        poll
                    }
                    Err(err) => {
                        errors += 1;
                        tracing::error!(%err, stage, errors, "stage worker failed");
                        error_pause(poll, errors)
                    }
                };
                if pause(pause_for, &mut shutdown).await {
                    break;
                }
            }
            tracing::info!(stage, "stage worker stopped");
            stage
        });
        names.insert(handle.id(), name);
    }

    while let Some(joined) = tasks.join_next_with_id().await {
        let died = match joined {
            Ok((_, _)) if *shutdown.borrow() => None,
            Ok((_, worker)) => Some((worker, "it returned before any shutdown signal".to_string())),
            Err(err) => {
                let worker = names
                    .get(&err.id())
                    .cloned()
                    .unwrap_or_else(|| "unknown".to_string());
                Some((worker, err.to_string()))
            }
        };
        if let Some((worker, reason)) = died {
            tracing::error!(
                worker,
                reason,
                "a worker died: stopping every worker so the process restarts"
            );
            tasks.abort_all();
            while let Some(other) = tasks.join_next().await {
                if let Err(err) = other
                    && !err.is_cancelled()
                {
                    tracing::error!(%err, "another worker ended abnormally while stopping");
                }
            }
            return Err(WorkError::WorkerDied { worker, reason });
        }
    }
    Ok(())
}

fn error_pause(poll: Duration, errors: u32) -> Duration {
    poll.saturating_mul(1 << errors.min(6)).min(MAX_ERROR_PAUSE)
}

/// Sleeps for `duration`, or less if shutdown is signalled meanwhile. Returns whether the
/// worker should stop.
async fn pause(duration: Duration, shutdown: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        () = tokio::time::sleep(duration) => *shutdown.borrow(),
        changed = shutdown.changed() => match changed {
            Ok(()) => *shutdown.borrow(),
            Err(_) => {
                // The sender is gone: nobody can signal shutdown any more, so stop now
                // rather than run unstoppable.
                tracing::warn!("shutdown signal sender dropped; stopping");
                true
            }
        },
    }
}

/// Runs `run` every `interval` until the shutdown signal; a failure is logged and retried
/// after a growing pause. The task's id, for naming it if it dies.
fn spawn_periodic<F, Fut>(
    tasks: &mut JoinSet<String>,
    name: &'static str,
    interval: Duration,
    poll: Duration,
    mut shutdown: watch::Receiver<bool>,
    run: F,
) -> tokio::task::Id
where
    F: Fn() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<(), sqlx::Error>> + Send,
{
    tasks
        .spawn(async move {
            let mut errors = 0u32;
            while !*shutdown.borrow() {
                let pause_for = match run().await {
                    Ok(()) => {
                        errors = 0;
                        interval
                    }
                    Err(err) => {
                        errors += 1;
                        tracing::error!(%err, errors, task = name, "periodic task failed");
                        error_pause(poll, errors)
                    }
                };
                if pause(pause_for, &mut shutdown).await {
                    break;
                }
            }
            name.to_string()
        })
        .id()
}
