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

/// Checks a range before anything is done with it: a reason, and an end after its start.
pub fn check(range: &ReplayRange<'_>) -> Result<(), ReplayError> {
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
    Ok(())
}

/// The states and stages past the stage's input: an item in one of those states, or dead
/// in one of those stages, is reset.
fn past(pipeline: &Pipeline, stage: &str) -> Result<(Vec<String>, Vec<String>), ReplayError> {
    let position = pipeline.position(stage)?;
    let downstream = &pipeline.stages()[position..];
    let states: Vec<String> = downstream
        .iter()
        .flat_map(|s| s.outputs().iter().map(|state| state.as_str().to_string()))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let stages = downstream.iter().map(|s| s.name().to_string()).collect();
    Ok((states, stages))
}

/// The items a replay of the range would reset now, oldest first.
pub async fn items(
    pipeline: &Pipeline,
    pool: &PgPool,
    range: &ReplayRange<'_>,
) -> Result<Vec<i64>, ReplayError> {
    check(range)?;
    let mut conn = pool.acquire().await?;
    selected(pipeline, &mut conn, range, false).await
}

/// The one selection both [`items`] and [`replay`] use; `lock`: the rows locked for the
/// transaction it runs in (the reset).
async fn selected(
    pipeline: &Pipeline,
    conn: &mut sqlx::PgConnection,
    range: &ReplayRange<'_>,
    lock: bool,
) -> Result<Vec<i64>, ReplayError> {
    let (past_states, past_stages) = past(pipeline, range.stage)?;
    let sql = format!(
        "SELECT s.raw_item_id FROM pipeline.item_states s JOIN ingest.raw_items r ON r.id = s.raw_item_id
          WHERE ($1::text IS NULL OR r.source_id = $1)
            AND r.first_seen_at >= $2
            AND ($3::timestamptz IS NULL OR r.first_seen_at < $3)
            AND (s.state = ANY($4) OR (s.state = 'dead' AND s.dead_stage = ANY($5)))
          ORDER BY s.raw_item_id {}",
        if lock { "FOR UPDATE OF s" } else { "" }
    );
    Ok(sqlx::query_scalar(&sql)
        .bind(range.source_id)
        .bind(range.since)
        .bind(range.until)
        .bind(&past_states)
        .bind(&past_stages)
        .fetch_all(&mut *conn)
        .await?)
}

/// Resets the range and logs the replay, in one transaction. Returns how many items were reset.
pub async fn replay(
    pipeline: &Pipeline,
    pool: &PgPool,
    range: &ReplayRange<'_>,
    clock: &dyn Clock,
) -> Result<u64, ReplayError> {
    check(range)?;
    let stage = pipeline.stage(range.stage)?;
    let (_, past_stages) = past(pipeline, range.stage)?;
    let now = clock.now();

    let mut tx = pool.begin().await?;
    let ids = selected(pipeline, &mut tx, range, true).await?;
    let reset = sqlx::query(
        "UPDATE pipeline.item_states s
            SET state = $1, attempts = 0, transient_failures = 0, retry_at = NULL, last_error = NULL, dead_stage = NULL,
                stage_versions = s.stage_versions - $3::text[], updated_at = $2
          WHERE s.raw_item_id = ANY($4)",
    )
    .bind(stage.input().as_str())
    .bind(now)
    .bind(&past_stages)
    .bind(&ids)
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
