//! Intake: every inbox item version gets an item state `new`, exactly once.
//!
//! Each intake looks at the inbox rows first seen since the previous intake started, minus
//! [`COMMIT_MARGIN`], and adds the ones without an item state (an anti-join, with
//! `ON CONFLICT DO NOTHING` as the last guard). Not a high-water mark on ids: ids and
//! `first_seen_at` are set when ingest's transaction runs, but the row becomes visible only
//! at commit, so a row can appear later than rows with newer values; the margin covers
//! ingest transactions that were still open. The first intake ever takes the whole inbox,
//! and after an outage the next one covers the whole gap. Concurrent intakes queue on the
//! progress row.

use chrono::{DateTime, Duration, Utc};
use sqlx::PgPool;

use crate::clock::Clock;

/// Longer than any ingest transaction (a job ingests one scraper output file).
pub const COMMIT_MARGIN: Duration = Duration::hours(1);

/// Adds new inbox versions; returns how many.
pub async fn intake(pool: &PgPool, clock: &dyn Clock) -> Result<u64, sqlx::Error> {
    let now = clock.now();
    let mut tx = pool.begin().await?;
    let last: Option<DateTime<Utc>> =
        sqlx::query_scalar("SELECT last_started_at FROM pipeline.intake WHERE singleton FOR UPDATE")
            .fetch_optional(&mut *tx)
            .await?;
    let since = last.map(|last| last - COMMIT_MARGIN);
    let added = sqlx::query(
        "INSERT INTO pipeline.item_states (raw_item_id, state, updated_at)
         SELECT r.id, 'new', $1
           FROM ingest.raw_items r
          WHERE ($2::timestamptz IS NULL OR r.first_seen_at >= $2)
            -- a context of another item (a comment, an article a resolver fetched) is not
            -- an item of its own: it reaches the pipeline through its request's answer
            AND r.parent_external_id IS NULL
            AND NOT EXISTS (SELECT 1 FROM pipeline.item_states s WHERE s.raw_item_id = r.id)
         ON CONFLICT (raw_item_id) DO NOTHING",
    )
    .bind(now)
    .bind(since)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    sqlx::query(
        "INSERT INTO pipeline.intake (singleton, last_started_at) VALUES (true, $1)
         ON CONFLICT (singleton) DO UPDATE SET last_started_at = greatest(pipeline.intake.last_started_at, $1)",
    )
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(added)
}
