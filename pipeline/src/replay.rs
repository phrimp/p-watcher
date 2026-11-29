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
//!
//! A range may name a [`Subset`] of its items (logged with them): one part of the
//! categories backfill ([`Selection`]), or the items that proposed a category (K.6,
//! [`crate::proposals`]).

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
    /// `None`: every item of the range past the stage's input. Some: only some of them, from
    /// the subset's own stage.
    pub selection: Option<Subset<'a>>,
}

/// Some of a range's items: replayed from the subset's own stage, and only those of the
/// range past that stage's input that it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Subset<'a> {
    /// One part of the categories backfill (K.5).
    Part(Selection),
    /// The items understood under a group's `other` that proposed this category (`group/slug`,
    /// K.6): replayed from understand once the operator approved the proposal or merged it
    /// into another category.
    Proposers(&'a str),
}

/// How a proposers' subset is named in `pipeline.replays` and `pipeline.llm_batches`.
const PROPOSERS: &str = "proposers:";

impl<'a> Subset<'a> {
    /// Its name in `pipeline.replays` and `pipeline.llm_batches`: a part's name, or
    /// `proposers:<group>/<slug>`.
    pub fn name(&self) -> String {
        match self {
            Subset::Part(part) => part.as_str().to_string(),
            Subset::Proposers(id) => format!("{PROPOSERS}{id}"),
        }
    }

    /// A name as [`Subset::name`] writes it; a proposed id must be a category id of a group
    /// (not its `other`), so it is safe to write into the selection's SQL.
    pub fn parse(name: &'a str) -> Option<Subset<'a>> {
        match name.strip_prefix(PROPOSERS) {
            Some(id) => {
                let named = crate::categories::check_id(id).is_ok()
                    && id.split_once('/').is_some_and(|(_, slug)| slug != "other");
                named.then_some(Subset::Proposers(id))
            }
            None => Selection::parse(name).map(Subset::Part),
        }
    }

    /// The stage it replays from.
    pub fn stage(&self) -> &'static str {
        match self {
            Subset::Part(part) => part.stage(),
            Subset::Proposers(_) => "understand",
        }
    }

    /// The condition on `s` (pipeline.item_states) it adds to the range's.
    fn condition(&self) -> Result<String, ReplayError> {
        match self {
            Subset::Part(part) => Ok(part.condition()),
            Subset::Proposers(id) => {
                // Checked here too (not only by `parse`): the id is written into the SQL.
                let (group, slug) = match (crate::categories::check_id(id), id.split_once('/')) {
                    (Ok(group), Some((_, slug))) if slug != "other" => (group, slug),
                    _ => return Err(ReplayError::Proposal((*id).to_string())),
                };
                Ok(format!(
                    "EXISTS (SELECT 1 FROM pipeline.understandings u
                             WHERE u.raw_item_id = s.raw_item_id AND u.category = '{}/other'
                               AND u.proposed_category->>'slug' = '{slug}')",
                    group.id()
                ))
            }
        }
    }
}

impl std::fmt::Display for Subset<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.name())
    }
}

/// The items of a range one part of the categories backfill (K.5, [`crate::backfill`])
/// replays: each from its own stage, and only those of the range past that stage's input
/// that it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Selection {
    /// Quarantined by the gate for `ad` and for nothing else: replayed from the gate.
    AdOnly,
    /// Understood as `news/other` (or the bare `other` a pipeline built before the groups,
    /// left running through K.1's migration, may still have stored): replayed from
    /// understand. Not an item already answered by a prompt that knows the groups (an LLM
    /// answer of `understand/5` or later: a re-run would only reuse it), nor one a person
    /// answered (reused too), nor one with an open understand question (a person is on it).
    NewsOther,
    /// Understood into `whats_on` or `classified`, and assembled by `assemble-1`, the
    /// assembler of before the groups' rules: replayed from the duplicate detector, so reposts
    /// and stories follow those rules (K.4).
    Regroup,
}

impl Selection {
    pub const ALL: [Selection; 3] = [Selection::AdOnly, Selection::NewsOther, Selection::Regroup];

    /// Its name in `pipeline.replays` and `pipeline.llm_batches`, and on the command line.
    pub fn as_str(self) -> &'static str {
        match self {
            Selection::AdOnly => "ad_only",
            Selection::NewsOther => "news_other",
            Selection::Regroup => "regroup",
        }
    }

    pub fn parse(name: &str) -> Option<Selection> {
        Selection::ALL.into_iter().find(|s| s.as_str() == name)
    }

    /// The stage it replays from.
    pub fn stage(self) -> &'static str {
        match self {
            Selection::AdOnly => "gate",
            Selection::NewsOther => "understand",
            Selection::Regroup => "dedupe",
        }
    }

    /// The condition on `s` (pipeline.item_states) it adds to the range's.
    fn condition(self) -> String {
        match self {
            Selection::AdOnly => "s.state = 'quarantined'
                AND EXISTS (SELECT 1 FROM pipeline.quality_verdicts q
                             WHERE q.raw_item_id = s.raw_item_id AND q.reasons = ARRAY['ad']::text[])"
                .to_string(),
            // Prompts numbered 5 or more must list the categories (llm.yaml refuses them
            // otherwise): their answers already know the groups.
            Selection::NewsOther => "EXISTS (SELECT 1 FROM pipeline.understandings u
                             WHERE u.raw_item_id = s.raw_item_id AND u.category IN ('news/other', 'other')
                               AND u.decided_by NOT LIKE 'human:%'
                               AND u.decided_by !~ '^llm:.*@understand/0*([5-9]|[1-9][0-9]+)$')
                AND NOT EXISTS (SELECT 1 FROM pipeline.review_queue r
                                 WHERE r.raw_item_id = s.raw_item_id AND r.task = 'understand'
                                   AND r.answered_at IS NULL AND r.withdrawn_at IS NULL)"
                .to_string(),
            Selection::Regroup => "split_part(s.stage_versions->>'assemble', '+', 1) = 'assemble-1'
                AND EXISTS (SELECT 1 FROM pipeline.understandings u
                             WHERE u.raw_item_id = s.raw_item_id
                               AND pipeline.category_group(u.category) IN ('whats_on', 'classified'))"
                .to_string(),
        }
    }
}

impl std::fmt::Display for Selection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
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
    #[error("{selection} replays from {expected}, not from {asked}")]
    SelectionStage {
        selection: String,
        expected: &'static str,
        asked: String,
    },
    #[error("{0:?} is not a category a proposal can name (group/name, not other)")]
    Proposal(String),
    #[error("{0} items is more than the replay log can count")]
    TooMany(u64),
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
}

/// Checks a range before anything is done with it: a reason, an end after its start, and a
/// selection's own stage.
pub fn check(range: &ReplayRange<'_>) -> Result<(), ReplayError> {
    if range.reason.trim().is_empty() {
        return Err(ReplayError::NoReason);
    }
    if let Some(selection) = range.selection
        && selection.stage() != range.stage
    {
        return Err(ReplayError::SelectionStage {
            selection: selection.name(),
            expected: selection.stage(),
            asked: range.stage.to_string(),
        });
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
    let condition = match range.selection {
        Some(selection) => format!("AND {}", selection.condition()?),
        None => String::new(),
    };
    let sql = format!(
        "SELECT s.raw_item_id FROM pipeline.item_states s JOIN ingest.raw_items r ON r.id = s.raw_item_id
          WHERE ($1::text IS NULL OR r.source_id = $1)
            AND r.first_seen_at >= $2
            AND ($3::timestamptz IS NULL OR r.first_seen_at < $3)
            AND (s.state = ANY($4) OR (s.state = 'dead' AND s.dead_stage = ANY($5)))
            {}
          ORDER BY s.raw_item_id {}",
        condition,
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
        "INSERT INTO pipeline.replays (stage, source_id, since, until, reason, items, replayed_at, selection)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(stage.name())
    .bind(range.source_id)
    .bind(range.since)
    .bind(range.until)
    .bind(range.reason.trim())
    .bind(i64::try_from(reset).map_err(|_| ReplayError::TooMany(reset))?)
    .bind(now)
    .bind(range.selection.map(|s| s.name()))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    tracing::info!(
        stage = stage.name(),
        source_id = range.source_id,
        reset,
        reason = range.reason,
        selection = range.selection.map(|s| s.name()),
        "replay"
    );
    Ok(reset)
}
