//! The stage runner (pipeline spec, "Stage runner").
//!
//! A [`Pipeline`] is the stage list in order. Each stage claims items in its input state
//! one at a time with `FOR NO KEY UPDATE SKIP LOCKED`, so any number of workers can run the same
//! stage; it processes the item and advances its state in the same transaction.
//!
//! Failures: the stage runs inside a savepoint. If it returns an error or panics, its
//! writes are rolled back and the item, still locked, gets `attempts + 1`, the error and a
//! retry time ([`retry_delay`]); it keeps its input state meanwhile. The
//! [`MAX_ATTEMPTS`]th failure makes it `dead`, with the stage that gave up. A worker that
//! dies mid-item holds no lock afterwards: its transaction is rolled back, and the item is
//! claimed again as if untouched.

use std::any::Any;
use std::collections::HashSet;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use futures::FutureExt;
use sqlx::{Connection, PgPool, Postgres, Transaction};

use crate::clock::Clock;
use crate::stage::{Done, Item, Stage};
use crate::stages;
use crate::state::State;

pub const MAX_ATTEMPTS: i32 = 3;
/// Transient failures (an outside service down, rate limiting, timing out) don't count
/// toward the attempts, but an item failing this many times in a row that way is dead
/// anyway (about an hour at the retry pace), so it can't be retried forever.
pub const MAX_TRANSIENT_FAILURES: i32 = 30;

/// Wait before the next attempt after `attempts` failures: 2 minutes, then 4.
pub fn retry_delay(attempts: i32) -> Duration {
    Duration::minutes(1i64 << attempts.clamp(1, 10))
}

#[derive(Debug, thiserror::Error)]
pub enum PipelineError {
    #[error("invalid stage list: {0}")]
    InvalidStages(String),
    #[error("no stage named {0:?}")]
    UnknownStage(String),
    #[error(transparent)]
    Config(#[from] crate::normalize::ConfigError),
    #[error(transparent)]
    GateConfig(#[from] stages::GateSetupError),
    #[error(transparent)]
    DedupeConfig(#[from] crate::dedupe::ConfigError),
    #[error(transparent)]
    Categories(#[from] crate::reload::LoadError<crate::categories::CategoriesError>),
    #[error(transparent)]
    UnderstandConfig(#[from] stages::UnderstandSetupError),
    #[error(transparent)]
    ResolveConfig(#[from] crate::resolve::ResolveSetupError),
    #[error(transparent)]
    AssembleConfig(#[from] crate::assemble::AssembleSetupError),
    #[error(transparent)]
    PublishConfig(#[from] crate::publish::PublishSetupError),
}

#[derive(Debug, thiserror::Error)]
pub enum RunnerError {
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Pipeline(#[from] PipelineError),
}

/// What happened to the one item a stage run claimed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Processed {
    Advanced {
        raw_item_id: i64,
        to: State,
    },
    /// A failed attempt; the item is retried after its backoff.
    Failed {
        raw_item_id: i64,
        attempts: i32,
        error: String,
    },
    Dead {
        raw_item_id: i64,
        error: String,
    },
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RunSummary {
    pub advanced: u64,
    /// Failed attempts that will be retried.
    pub failed: u64,
    pub dead: u64,
}

impl RunSummary {
    fn add(&mut self, processed: &Processed) {
        match processed {
            Processed::Advanced { .. } => self.advanced += 1,
            Processed::Failed { .. } => self.failed += 1,
            Processed::Dead { .. } => self.dead += 1,
        }
    }
}

pub struct Pipeline {
    stages: Vec<Arc<dyn Stage>>,
}

impl Pipeline {
    /// Checks the order: the first stage takes `new` items, every later stage takes a state
    /// an earlier stage produces; names are unique; no stage outputs `new` or `dead`.
    pub fn new(stages: Vec<Arc<dyn Stage>>) -> Result<Pipeline, PipelineError> {
        let mut names = HashSet::new();
        let mut produced = HashSet::from([State::New]);
        for stage in &stages {
            if !names.insert(stage.name().to_string()) {
                return Err(PipelineError::InvalidStages(format!(
                    "two stages named {:?}",
                    stage.name()
                )));
            }
            if !produced.contains(&stage.input()) {
                return Err(PipelineError::InvalidStages(format!(
                    "stage {:?} takes {} items, which no earlier stage produces",
                    stage.name(),
                    stage.input()
                )));
            }
            if stage.outputs().is_empty()
                || stage
                    .outputs()
                    .iter()
                    .any(|s| matches!(s, State::New | State::Dead))
            {
                return Err(PipelineError::InvalidStages(format!(
                    "stage {:?} must output at least one state, never new or dead",
                    stage.name()
                )));
            }
            produced.extend(stage.outputs().iter().copied());
        }
        Ok(Pipeline { stages })
    }

    /// The walking skeleton: every stage a stub.
    pub fn skeleton() -> Pipeline {
        let stages = stages::skeleton()
            .into_iter()
            .map(|s| Arc::new(s) as Arc<dyn Stage>)
            .collect();
        Pipeline { stages }
    }

    /// The pipeline as built so far: every real stage, configured from
    /// `config_dir`, and stubs for the rest.
    pub fn with_config(config_dir: &std::path::Path) -> Result<Pipeline, PipelineError> {
        let normalizer = crate::normalize::Normalizer::from_file(&config_dir.join("normalizer.yaml"))?;
        let gate = stages::Gate::load(
            &config_dir.join("quality.yaml"),
            &config_dir.join("sources.yaml"),
            &config_dir.join("categories.yaml"),
        )?;
        let deduper = crate::dedupe::Deduper::from_file(&config_dir.join("dedupe.yaml"))?;
        Pipeline::skeleton()
            .replace(Arc::new(stages::Normalize::new(normalizer)))?
            .replace(Arc::new(gate))?
            .replace(Arc::new(stages::Dedupe::new(
                deduper,
                crate::categories::CategoryFile::load(&config_dir.join("categories.yaml"))?,
            )))?
            .replace(Arc::new(stages::Understand::load(
                &config_dir.join("engine.yaml"),
                &config_dir.join("categories.yaml"),
                &config_dir.join("sources.yaml"),
                &config_dir.join("llm.yaml"),
            )?))?
            .replace(Arc::new(crate::resolve::Resolve::load(
                &config_dir.join("places.yaml"),
                &config_dir.join("llm.yaml"),
            )?))?
            .replace(Arc::new(crate::assemble::Assemble::load(
                &config_dir.join("stories.yaml"),
                &config_dir.join("categories.yaml"),
                &config_dir.join("sources.yaml"),
                &config_dir.join("llm.yaml"),
            )?))?
            .replace(Arc::new(crate::publish::Publish::load(
                &config_dir.join("sources.yaml"),
                &config_dir.join("categories.yaml"),
            )?))
    }

    /// The same pipeline with the stage of the same name swapped for `stage`.
    pub fn replace(self, stage: Arc<dyn Stage>) -> Result<Pipeline, PipelineError> {
        let position = self
            .stages
            .iter()
            .position(|s| s.name() == stage.name())
            .ok_or_else(|| PipelineError::UnknownStage(stage.name().to_string()))?;
        let mut stages = self.stages;
        stages[position] = stage;
        Pipeline::new(stages)
    }

    pub fn stages(&self) -> &[Arc<dyn Stage>] {
        &self.stages
    }

    /// Where the named stage is in the pipeline order.
    pub fn position(&self, name: &str) -> Result<usize, PipelineError> {
        self.stages
            .iter()
            .position(|s| s.name() == name)
            .ok_or_else(|| PipelineError::UnknownStage(name.to_string()))
    }

    pub fn stage(&self, name: &str) -> Result<&Arc<dyn Stage>, PipelineError> {
        self.stages
            .iter()
            .find(|s| s.name() == name)
            .ok_or_else(|| PipelineError::UnknownStage(name.to_string()))
    }

    /// Claims and processes one item for the named stage; `None` when no item is ready.
    pub async fn run_once(
        &self,
        pool: &PgPool,
        stage_name: &str,
        clock: &dyn Clock,
    ) -> Result<Option<Processed>, RunnerError> {
        let stage = self.stage(stage_name)?;
        let now = clock.now();
        let mut tx = pool.begin().await?;
        let claimed: Option<(i64, i32)> = sqlx::query_as(
            "SELECT raw_item_id, attempts FROM pipeline.item_states
              WHERE state = $1 AND (retry_at IS NULL OR retry_at <= $2)
              ORDER BY raw_item_id
              LIMIT 1
              FOR NO KEY UPDATE SKIP LOCKED",
        )
        .bind(stage.input().as_str())
        .bind(now)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((raw_item_id, attempts)) = claimed else {
            tx.rollback().await?;
            stage.idle(pool, now).await;
            return Ok(None);
        };
        let item = Item {
            raw_item_id,
            attempts,
            now,
            pool: pool.clone(),
        };

        let mut savepoint = tx.begin().await?;
        let outcome = AssertUnwindSafe(stage.process(&mut savepoint, &item))
            .catch_unwind()
            .await;
        let mut transient = false;
        let error = match outcome {
            Ok(Ok(done)) if stage.outputs().contains(&done.to) => {
                savepoint.commit().await?;
                return advance(tx, stage.as_ref(), item, done, now).await.map(Some);
            }
            Ok(Ok(Done { to, .. })) => format!(
                "{}: returned state {to}, which is not one of its outputs",
                stage.name()
            ),
            Ok(Err(err)) => {
                transient = err.transient;
                format!("{}: {err}", stage.name())
            }
            Err(panic) => format!("{}: panicked: {}", stage.name(), panic_message(panic.as_ref())),
        };
        if let Err(rollback) = savepoint.rollback().await {
            // The stage left the connection unusable (a panic mid-query, a protocol error):
            // this transaction is lost, and with it the item's lock. Record the attempt in a
            // new transaction anyway, or the item would be claimed and fail forever without
            // ever counting toward dead.
            drop(tx);
            tracing::error!(raw_item_id, stage = stage.name(), %rollback, "stage broke the database connection");
            let error = format!("{error} (and it broke the database connection: {rollback})");
            let mut tx = pool.begin().await?;
            let current: Option<i32> = sqlx::query_scalar(
                "SELECT attempts FROM pipeline.item_states
                  WHERE raw_item_id = $1 AND state = $2
                  FOR NO KEY UPDATE",
            )
            .bind(raw_item_id)
            .bind(stage.input().as_str())
            .fetch_optional(&mut *tx)
            .await?;
            let Some(attempts) = current else {
                // Another worker moved it on in the meantime: nothing left to record.
                tx.rollback().await?;
                return Ok(Some(Processed::Failed {
                    raw_item_id,
                    attempts: if transient {
                        item.attempts
                    } else {
                        item.attempts + 1
                    },
                    error,
                }));
            };
            let item = Item {
                raw_item_id,
                attempts,
                now,
                pool: pool.clone(),
            };
            return record_failure(tx, stage.as_ref(), item, error, now, transient)
                .await
                .map(Some);
        }
        record_failure(tx, stage.as_ref(), item, error, now, transient)
            .await
            .map(Some)
    }

    /// Runs every stage, in order, until no stage finds a ready item.
    pub async fn run_until_idle(&self, pool: &PgPool, clock: &dyn Clock) -> Result<RunSummary, RunnerError> {
        let mut summary = RunSummary::default();
        loop {
            let mut progressed = false;
            for stage in &self.stages {
                while let Some(processed) = self.run_once(pool, stage.name(), clock).await? {
                    progressed = true;
                    summary.add(&processed);
                }
            }
            if !progressed {
                return Ok(summary);
            }
        }
    }
}

async fn advance(
    mut tx: Transaction<'static, Postgres>,
    stage: &dyn Stage,
    item: Item,
    done: Done,
    now: DateTime<Utc>,
) -> Result<Processed, RunnerError> {
    let to = done.to;
    sqlx::query(
        "UPDATE pipeline.item_states
            SET state = $2, attempts = 0, transient_failures = 0, retry_at = NULL, last_error = NULL,
                stage_versions = stage_versions || jsonb_build_object($3::text, $4::text),
                updated_at = $5
          WHERE raw_item_id = $1",
    )
    .bind(item.raw_item_id)
    .bind(to.as_str())
    .bind(stage.name())
    .bind(done.version.as_str())
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Processed::Advanced {
        raw_item_id: item.raw_item_id,
        to,
    })
}

async fn record_failure(
    mut tx: Transaction<'static, Postgres>,
    stage: &dyn Stage,
    item: Item,
    error: String,
    now: DateTime<Utc>,
    transient: bool,
) -> Result<Processed, RunnerError> {
    // A transient failure (an outside service) doesn't count toward the attempts: the item
    // is tried again later, until MAX_TRANSIENT_FAILURES of them.
    if transient {
        let failures: i32 = sqlx::query_scalar(
            "UPDATE pipeline.item_states
                SET transient_failures = transient_failures + 1, retry_at = $2, last_error = $3, updated_at = $4
              WHERE raw_item_id = $1
          RETURNING transient_failures",
        )
        .bind(item.raw_item_id)
        .bind(now + retry_delay(1))
        .bind(&error)
        .bind(now)
        .fetch_one(&mut *tx)
        .await?;
        let processed = if failures >= MAX_TRANSIENT_FAILURES {
            sqlx::query(
                "UPDATE pipeline.item_states SET state = 'dead', retry_at = NULL, dead_stage = $2 WHERE raw_item_id = $1",
            )
            .bind(item.raw_item_id)
            .bind(stage.name())
            .execute(&mut *tx)
            .await?;
            tracing::error!(raw_item_id = item.raw_item_id, stage = stage.name(), failures, %error, "item is dead after transient failures");
            Processed::Dead {
                raw_item_id: item.raw_item_id,
                error,
            }
        } else {
            tracing::warn!(raw_item_id = item.raw_item_id, stage = stage.name(), failures, %error, "item failed transiently, will retry");
            Processed::Failed {
                raw_item_id: item.raw_item_id,
                attempts: item.attempts,
                error,
            }
        };
        tx.commit().await?;
        return Ok(processed);
    }
    let attempts = item.attempts + 1;
    let processed = if attempts >= MAX_ATTEMPTS {
        sqlx::query(
            "UPDATE pipeline.item_states
                SET state = 'dead', attempts = $2, retry_at = NULL, last_error = $3,
                    dead_stage = $4, updated_at = $5
              WHERE raw_item_id = $1",
        )
        .bind(item.raw_item_id)
        .bind(attempts)
        .bind(&error)
        .bind(stage.name())
        .bind(now)
        .execute(&mut *tx)
        .await?;
        tracing::error!(raw_item_id = item.raw_item_id, stage = stage.name(), attempts, %error, "item is dead");
        Processed::Dead {
            raw_item_id: item.raw_item_id,
            error,
        }
    } else {
        sqlx::query(
            "UPDATE pipeline.item_states
                SET attempts = $2, retry_at = $3, last_error = $4, updated_at = $5
              WHERE raw_item_id = $1",
        )
        .bind(item.raw_item_id)
        .bind(attempts)
        .bind(now + retry_delay(attempts))
        .bind(&error)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        tracing::warn!(raw_item_id = item.raw_item_id, stage = stage.name(), attempts, %error, "item failed, will retry");
        Processed::Failed {
            raw_item_id: item.raw_item_id,
            attempts,
            error,
        }
    };
    tx.commit().await?;
    Ok(processed)
}

/// The text a panic was raised with (`panic!("...")` gives a `&str` or a `String`).
fn panic_message(panic: &(dyn Any + Send)) -> String {
    if let Some(text) = panic.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = panic.downcast_ref::<String>() {
        text.clone()
    } else {
        "a non-text panic payload".to_string()
    }
}
