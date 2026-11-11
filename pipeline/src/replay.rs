//! Replay (pipeline spec, "Stage runner"): reset the items of a source (or every source)
//! first seen in a time range back to a stage's input state, so that stage and every stage
//! after it run on them again, after a fix or a rule change.
//!
//! An item is reset only if it got past the stage's input: its state is an output of that
//! stage or of a later one, or it died in that stage or a later one. Items still upstream,
//! or that went another way earlier (a `quarantined` item, for a replay from `understand`),
//! are left alone. Reset items start again with no attempts and no error, and lose the
//! version stamps of the stages they will go through again. Each replay is
//! logged in `pipeline.replays` with its reason and item count.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use sqlx::PgPool;

use crate::clock::Clock;
use crate::runner::{Pipeline, PipelineError};

#[derive(Debug, Clone)]
pub struct ReplayRange<'a> {
    pub stage: &'a str,
    /// `None`: every source.
    pub source_id: Option<&'a str>,
    /// Inbox rows first seen at or after this time…
    pub since: DateTime<Utc>,
    /// …and before this one (`None`: up to now).
    pub until: Option<DateTime<Utc>>,
    /// Why: kept in the replay log. Required.
    pub reason: &'a str,
}

#[derive(Debug, thiserror::Error)]
pub enum ReplayError {
    #[error(transparent)]
    Pipeline(#[from] PipelineError),
    #[error("a replay needs a reason")]
    NoReason,
    #[error("the range ends ({until}) before it starts ({since})")]
    EmptyRange {
        since: DateTime<Utc>,
        until: DateTime<Utc>,
    },
    #[error("{0} items is more than the replay log can count")]
    TooMany(u64),
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
}

/// Resets the range and logs the replay, in one transaction. Returns how many items were reset.
pub async fn replay(
    pipeline: &Pipeline,
    pool: &PgPool,
    range: &ReplayRange<'_>,
    clock: &dyn Clock,
) -> Result<u64, ReplayError> {
    if range.reason.trim().is_empty() {
        return Err(ReplayError::NoReason);
    }
    if let Some(until) = range.until
        && until < range.since
    {
        return Err(ReplayError::EmptyRange {
            since: range.since,
            until,
        });
    }
    let position = pipeline.position(range.stage)?;
    let stage = &pipeline.stages()[position];
    let downstream = &pipeline.stages()[position..];
    let past_states: Vec<&str> = downstream
        .iter()
        .flat_map(|s| s.outputs().iter().map(|state| state.as_str()))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let past_stages: Vec<&str> = downstream.iter().map(|s| s.name()).collect();
    let now = clock.now();

    let mut tx = pool.begin().await?;
    let reset = sqlx::query(
        "UPDATE pipeline.item_states s
            SET state = $1, attempts = 0, transient_failures = 0, retry_at = NULL, last_error = NULL, dead_stage = NULL,
                stage_versions = s.stage_versions - $7::text[], updated_at = $2
           FROM ingest.raw_items r
          WHERE r.id = s.raw_item_id
            AND ($3::text IS NULL OR r.source_id = $3)
            AND r.first_seen_at >= $4
            AND ($5::timestamptz IS NULL OR r.first_seen_at < $5)
            AND (s.state = ANY($6) OR (s.state = 'dead' AND s.dead_stage = ANY($7)))",
    )
    .bind(stage.input().as_str())
    .bind(now)
    .bind(range.source_id)
    .bind(range.since)
    .bind(range.until)
    .bind(&past_states)
    .bind(&past_stages)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    sqlx::query(
        "INSERT INTO pipeline.replays (stage, source_id, since, until, reason, items, replayed_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(stage.name())
    .bind(range.source_id)
    .bind(range.since)
    .bind(range.until)
    .bind(range.reason.trim())
    .bind(i64::try_from(reset).map_err(|_| ReplayError::TooMany(reset))?)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    tracing::info!(
        stage = stage.name(),
        source_id = range.source_id,
        reset,
        reason = range.reason,
        "replay"
    );
    Ok(reset)
}
