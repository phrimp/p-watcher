//! Category proposals (docs/specs/categories.md, "Proposals and approval"; implementation
//! plan slice K.6). An understand answer that files an item under its group's `other`
//! because no category fits proposes one (`pipeline.understandings.proposed_category`,
//! K.3). The operator:
//! - [`list`]s the proposals made for at least 5 items in the last 7 days, by exact slug
//!   within their group, with 3 sample summaries; proposals decided already, or listed in
//!   `categories.yaml`, are left out;
//! - [`approve`]s one: the category is written into `categories.yaml`
//!   ([`crate::categories::add_category`], atomically) and its proposers are replayed from
//!   understand ([`crate::replay::Subset::Proposers`]): the LLM is asked again with the new
//!   list (an earlier answer that proposed a category now listed isn't used again), a
//!   person's answer is filed under it. More than [`BATCH_ABOVE`] proposers go through a
//!   batch ([`crate::batch::submit`], under the daily cap); fewer replay at once, after the
//!   running workers have re-read the file;
//! - [`merge`]s one into an existing category of its group (`--into`): recorded, and the
//!   proposers replayed; the understand stage files every answer proposing it under that
//!   category, with no new LLM call for an answer it has already;
//! - [`reject`]s one: only recorded, so it isn't listed again.
//!
//! [`flagged`]: the recurring `flagged/*` items the LLM decided (no spam pattern caught them),
//! by signature, for the operator to write gate patterns or approve rules. Nothing is learned
//! from it automatically.

use std::path::Path;

use chrono::{DateTime, Duration, Utc};
use sqlx::PgPool;

use crate::categories::{Categories, Group, NewCategory, add_category, check_id, write_atomically};
use crate::clock::Clock;
use crate::replay::{ReplayRange, Subset};
use crate::runner::Pipeline;

/// Above this many proposers, an approval's replay goes through a batch (the spec's "batch
/// threshold"); at or below, the workers ask live.
pub const BATCH_ABOVE: usize = 50;
/// The proposals listed by default: made for at least this many items…
pub const MIN_ITEMS: i64 = 5;
/// …in this many days.
pub const DAYS: i64 = 7;
/// Sample summaries shown per proposal.
const SAMPLES: i64 = 3;

#[derive(Debug, thiserror::Error)]
pub enum ProposalError {
    #[error("{0}")]
    Refused(String),
    #[error(transparent)]
    Add(#[from] crate::categories::AddError),
    #[error(transparent)]
    Categories(#[from] crate::reload::LoadError<crate::categories::CategoriesError>),
    #[error("cannot read {path}: {source}")]
    Read { path: String, source: std::io::Error },
    #[error("cannot write {path}: {source}")]
    Write { path: String, source: std::io::Error },
    #[error(
        "{items} items proposed {category}: more than the batch threshold, so they go through a batch, \
         and {why}; nothing was changed"
    )]
    NoBatch {
        category: String,
        items: usize,
        why: String,
    },
    #[error(
        "{category} is written into categories.yaml, but its proposers weren't replayed: {error}; run approve again to replay"
    )]
    AfterWrite { category: String, error: String },
    #[error("the understand stage can't be loaded: {0}")]
    Understand(#[from] crate::stages::UnderstandSetupError),
    #[error(transparent)]
    Batch(#[from] crate::batch::BatchError),
    #[error(transparent)]
    Replay(#[from] crate::replay::ReplayError),
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
}

/// One proposal, as [`list`] gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    /// `group/slug`.
    pub category: String,
    /// Items that proposed it in the window.
    pub items: i64,
    /// The labels most of them gave.
    pub label_vi: String,
    pub label_en: String,
    /// Up to 3 summaries, newest first.
    pub samples: Vec<String>,
}

impl std::fmt::Display for Proposal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(
            f,
            "{}  {} items  vi: {:?}  en: {:?}",
            self.category, self.items, self.label_vi, self.label_en
        )?;
        for sample in &self.samples {
            writeln!(f, "    - {sample}")?;
        }
        Ok(())
    }
}

/// The proposals made for at least `min_items` items understood in the `days` before `now`,
/// most items first, by exact slug within their group (`group/slug`); those already decided
/// (approved, merged, rejected) or listed in `categories` are left out.
pub async fn list(
    pool: &PgPool,
    categories: &Categories,
    now: DateTime<Utc>,
    days: i64,
    min_items: i64,
) -> Result<Vec<Proposal>, sqlx::Error> {
    type Row = (String, i64, String, String, Vec<String>);
    let rows: Vec<Row> = sqlx::query_as(
        "WITH proposed AS (
             SELECT split_part(u.category, '/', 1) || '/' || (u.proposed_category->>'slug') AS category,
                    u.proposed_category->>'label_vi' AS label_vi, u.proposed_category->>'label_en' AS label_en,
                    u.summary, u.understood_at, u.raw_item_id
               FROM pipeline.understandings u
              WHERE u.proposed_category IS NOT NULL AND u.understood_at > $1 AND u.understood_at <= $2),
         counted AS (
             SELECT category, count(*) AS items FROM proposed GROUP BY category HAVING count(*) >= $3)
         SELECT c.category, c.items,
                (SELECT label_vi FROM proposed p WHERE p.category = c.category
                  GROUP BY label_vi ORDER BY count(*) DESC, label_vi LIMIT 1),
                (SELECT label_en FROM proposed p WHERE p.category = c.category
                  GROUP BY label_en ORDER BY count(*) DESC, label_en LIMIT 1),
                ARRAY(SELECT summary FROM proposed p WHERE p.category = c.category
                       ORDER BY understood_at DESC, raw_item_id DESC LIMIT $4)
           FROM counted c
          WHERE NOT EXISTS (SELECT 1 FROM pipeline.category_proposals d WHERE d.category = c.category)
          ORDER BY c.items DESC, c.category",
    )
    .bind(now - Duration::days(days))
    .bind(now)
    .bind(min_items)
    .bind(SAMPLES)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .filter(|(category, ..)| !categories.contains(category))
        .map(|(category, items, label_vi, label_en, samples)| Proposal {
            category,
            items,
            label_vi,
            label_en,
            samples,
        })
        .collect())
}

/// A proposed category's id, checked: `group/slug` of a known group, not its `other`.
fn proposed(id: &str) -> Result<Group, ProposalError> {
    let group = check_id(id).map_err(ProposalError::Refused)?;
    if id.ends_with("/other") {
        return Err(ProposalError::Refused(format!(
            "{id}: a proposal is never a group's other"
        )));
    }
    Ok(group)
}

async fn record(
    pool: &PgPool,
    category: &str,
    decision: &str,
    into: Option<&str>,
    items: usize,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO pipeline.category_proposals (category, decision, into_category, items, decided_at)
         VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (category) DO UPDATE SET decision = EXCLUDED.decision,
             into_category = EXCLUDED.into_category, items = EXCLUDED.items, decided_at = EXCLUDED.decided_at",
    )
    .bind(category)
    .bind(decision)
    .bind(into)
    .bind(i32::try_from(items).unwrap_or(i32::MAX))
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

/// The decision recorded for a proposal, if any: (decision, into).
async fn decision(pool: &PgPool, category: &str) -> Result<Option<(String, Option<String>)>, sqlx::Error> {
    sqlx::query_as("SELECT decision, into_category FROM pipeline.category_proposals WHERE category = $1")
        .bind(category)
        .fetch_optional(pool)
        .await
}

/// Puts back the decision a failed approval or merge replaced (none: removed).
async fn restore(
    pool: &PgPool,
    category: &str,
    before: Option<(String, Option<String>)>,
    now: DateTime<Utc>,
) {
    let restored = match &before {
        None => sqlx::query("DELETE FROM pipeline.category_proposals WHERE category = $1")
            .bind(category)
            .execute(pool)
            .await
            .map(|_| ()),
        Some((decision, into)) => record(pool, category, decision, into.as_deref(), 0, now).await,
    };
    if let Err(err) = restored {
        tracing::error!(category, %err, "cannot put back the proposal's earlier decision");
    }
}

/// The items whose current understanding proposes `category` (`group/slug`).
pub async fn proposing(pool: &PgPool, category: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT count(*) FROM pipeline.understandings
          WHERE category = split_part($1, '/', 1) || '/other' AND proposed_category->>'slug' = split_part($1, '/', 2)",
    )
    .bind(category)
    .fetch_one(pool)
    .await
}

/// What an approval or a merge needs: the pipeline and its configuration folder (the file
/// to write, and the understand stage for a batch), the API client and the clock.
pub struct Ops<'a> {
    pub pipeline: &'a Pipeline,
    pub pool: &'a PgPool,
    pub config_dir: &'a Path,
    pub client: &'a crate::llm::ClaudeClient,
    pub clock: &'a dyn Clock,
    /// How long to wait after writing `categories.yaml` before a live replay, so the running
    /// workers have usually re-read it ([`crate::reload::CHECK_EVERY`] and a little more).
    /// Only an optimisation: a worker that hasn't re-read it yet makes the item wait (a
    /// transient error) rather than file it under `other` again.
    pub reload_wait: std::time::Duration,
    /// Above this many proposers the replay goes through a batch ([`BATCH_ABOVE`]).
    pub batch_above: usize,
}

/// The proposers of `category` across the whole inbox, from understand.
fn proposers<'a>(category: &'a str, reason: &'a str) -> ReplayRange<'a> {
    ReplayRange {
        stage: "understand",
        source_id: None,
        since: DateTime::<Utc>::UNIX_EPOCH,
        until: None,
        reason,
        selection: Some(Subset::Proposers(category)),
    }
}

/// How the proposers were replayed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Replayed {
    /// Reset now (this many items): the workers take them.
    Now { reset: u64 },
    /// Sent as a batch (or replayed at once when no item needed the LLM).
    Batch(crate::batch::Submitted),
}

/// What [`approve`] or [`merge`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approved {
    /// False: nothing written (a merge, or the category was in `categories.yaml` already).
    pub written: bool,
    /// The proposers replayed.
    pub items: usize,
    pub replayed: Replayed,
    /// The items still proposing it when the command ended: the workers move them as they
    /// understand them again (0 once they have).
    pub still_proposing: i64,
}

/// The advisory lock every approval and merge holds from reading `categories.yaml` to the
/// end of its replay, so two can't interleave their writes and replays.
const LOCK: &str = "observe-pipeline categories approve";

/// Runs `work` holding [`LOCK`] (waiting for another approval to finish).
async fn locked<T>(
    pool: &PgPool,
    work: impl std::future::Future<Output = Result<T, ProposalError>>,
) -> Result<T, ProposalError> {
    let mut conn = pool.acquire().await?;
    sqlx::query("SELECT pg_advisory_lock(hashtext($1))")
        .bind(LOCK)
        .execute(&mut *conn)
        .await?;
    let done = work.await;
    let unlocked: Result<bool, sqlx::Error> = sqlx::query_scalar("SELECT pg_advisory_unlock(hashtext($1))")
        .bind(LOCK)
        .fetch_one(&mut *conn)
        .await;
    if !matches!(unlocked, Ok(true)) {
        // The lock is the session's: closing the connection releases it.
        tracing::error!(
            ?unlocked,
            "cannot release the categories lock; closing its connection"
        );
        conn.detach();
    }
    done
}

/// Whether `items` questions can go through a batch now: the LLM on with a batch section,
/// and the estimate (every item asked, at the model's live average and the batch price)
/// within what is left of today's cap. Checked before anything changes.
async fn batch_ready(ops: &Ops<'_>, category: &str, items: usize) -> Result<(), ProposalError> {
    let now = ops.clock.now();
    let understand = load_understand(ops.config_dir)?;
    let refused = |why: String| ProposalError::NoBatch {
        category: category.to_string(),
        items,
        why,
    };
    let state = understand.llm_settings(now);
    let settings = match state.as_deref() {
        None => return Err(refused("there is no llm.yaml".into())),
        Some(crate::llm::LlmState::Off(why)) => return Err(refused(format!("the LLM is off ({why})"))),
        Some(crate::llm::LlmState::On(settings)) => settings,
    };
    let Some(batch) = settings.batch else {
        return Err(refused("llm.yaml has no batch section".into()));
    };
    let spent = crate::llm::spent_today(ops.pool, now).await?;
    let average = crate::batch::cost_basis(
        ops.pool,
        &settings.understand.model,
        &settings.understand_version(),
    )
    .await?
    .map_or(0.0, |basis| basis.per_question_usd);
    #[allow(clippy::cast_precision_loss)] // a count of items: far below 2^52
    let estimate = average * batch.price_share * items as f64;
    if spent + estimate > settings.daily_spend_cap_usd {
        return Err(refused(format!(
            "today's spending ({spent:.4} US$) and the estimate ({estimate:.4} US$) pass the daily cap ({} US$)",
            settings.daily_spend_cap_usd
        )));
    }
    Ok(())
}

/// Approves a proposal (see the module documentation), holding [`LOCK`]. Checked before
/// anything changes: the id and labels, the file with the line added, and for more than
/// [`BATCH_ABOVE`] proposers that a batch can be sent within today's cap. Then the file is
/// written (refused if it changed since it was read), the decision recorded (the stage
/// makes items wait while their worker's list lags it) and the proposers replayed; a replay
/// that fails takes the decision back, and the error says the file is written. Approving
/// again a category already in the file writes nothing and replays its proposers again.
pub async fn approve(ops: &Ops<'_>, new: &NewCategory<'_>) -> Result<Approved, ProposalError> {
    locked(ops.pool, approve_locked(ops, new)).await
}

async fn approve_locked(ops: &Ops<'_>, new: &NewCategory<'_>) -> Result<Approved, ProposalError> {
    proposed(new.id)?;
    let path = ops.config_dir.join("categories.yaml");
    let read = std::fs::read(&path).map_err(|source| ProposalError::Read {
        path: path.display().to_string(),
        source,
    })?;
    let text = String::from_utf8(read.clone()).map_err(|err| ProposalError::Read {
        path: path.display().to_string(),
        source: std::io::Error::other(err),
    })?;
    let listed = Categories::from_bytes(&path, read.clone())
        .map_err(crate::categories::AddError::from)?
        .contains(new.id);
    let written = if listed {
        None
    } else {
        Some(add_category(&path, &text, new)?)
    };
    let reason = format!("category {} approved (K.6)", new.id);
    let range = proposers(new.id, &reason);
    let items = crate::replay::items(ops.pipeline, ops.pool, &range).await?;
    let batched = items.len() > ops.batch_above;
    if batched {
        batch_ready(ops, new.id, items.len()).await?;
    }
    if let Some(text) = &written {
        write_atomically(&path, &read, text.as_bytes()).map_err(|source| ProposalError::Write {
            path: path.display().to_string(),
            source,
        })?;
        tracing::info!(
            category = new.id,
            "category approved: written into categories.yaml"
        );
    }
    let after_write = |error: String| ProposalError::AfterWrite {
        category: new.id.to_string(),
        error,
    };
    let now = ops.clock.now();
    let before = decision(ops.pool, new.id)
        .await
        .map_err(|e| after_write(e.to_string()))?;
    record(ops.pool, new.id, "approved", None, items.len(), now)
        .await
        .map_err(|e| after_write(e.to_string()))?;
    let replayed: Result<Replayed, String> = async {
        if batched {
            // Loaded after the write: the questions are asked with the new list.
            let understand = load_understand(ops.config_dir).map_err(|e| e.to_string())?;
            let submitted =
                crate::batch::submit(ops.pipeline, &understand, ops.pool, ops.client, &range, ops.clock)
                    .await
                    .map_err(|e| e.to_string())?;
            return Ok(Replayed::Batch(submitted));
        }
        if written.is_some() && !items.is_empty() {
            tokio::time::sleep(ops.reload_wait).await;
        }
        // Edited meanwhile by hand? The replay is for a category the file lists.
        let still = Categories::from_file(&path).map_err(|e| e.to_string())?;
        if !still.contains(new.id) {
            return Err(format!("{} no longer lists it", path.display()));
        }
        let reset = crate::replay::replay(ops.pipeline, ops.pool, &range, ops.clock)
            .await
            .map_err(|e| e.to_string())?;
        Ok(Replayed::Now { reset })
    }
    .await;
    let replayed = match replayed {
        Ok(replayed) => replayed,
        Err(error) => {
            restore(ops.pool, new.id, before, now).await;
            return Err(after_write(error));
        }
    };
    Ok(Approved {
        written: written.is_some(),
        items: items.len(),
        replayed,
        still_proposing: proposing(ops.pool, new.id).await?,
    })
}

fn load_understand(config_dir: &Path) -> Result<crate::stages::Understand, ProposalError> {
    Ok(crate::stages::Understand::load(
        &config_dir.join("engine.yaml"),
        &config_dir.join("categories.yaml"),
        &config_dir.join("sources.yaml"),
        &config_dir.join("llm.yaml"),
    )?)
}

/// A proposal the operator can still decide on: not in `list` (approved already), and
/// proposed by an item now or decided before.
async fn decidable(pool: &PgPool, list: &Categories, category: &str) -> Result<Group, ProposalError> {
    let group = proposed(category)?;
    if list.contains(category) {
        return Err(ProposalError::Refused(format!(
            "{category} is in categories.yaml: it was approved, there is nothing left to decide"
        )));
    }
    if proposing(pool, category).await? == 0 && decision(pool, category).await?.is_none() {
        return Err(ProposalError::Refused(format!(
            "no item proposes {category}: see `categories proposals`"
        )));
    }
    Ok(group)
}

/// Merges a proposal into `into`, a category of its group in `categories.yaml` other than its
/// `other`, holding [`LOCK`]: recorded (so it isn't listed again, and the understand stage
/// files every answer proposing it under `into`), and its proposers replayed from
/// understand: at once, or for more than [`BATCH_ABOVE`] through a batch (most ask nothing:
/// their earlier answer is used again), checked against today's cap before anything
/// changes. A replay that fails takes the decision back.
pub async fn merge(ops: &Ops<'_>, category: &str, into: &str) -> Result<Approved, ProposalError> {
    locked(ops.pool, merge_locked(ops, category, into)).await
}

async fn merge_locked(ops: &Ops<'_>, category: &str, into: &str) -> Result<Approved, ProposalError> {
    let list = Categories::from_file(&ops.config_dir.join("categories.yaml"))?;
    let group = decidable(ops.pool, &list, category).await?;
    if !list.all().iter().any(|c| c.id == into) {
        return Err(ProposalError::Refused(format!(
            "{into} is not in categories.yaml: --into names an existing category"
        )));
    }
    if crate::categories::group_of(into) != Some(group) {
        return Err(ProposalError::Refused(format!(
            "{into} is not in the group {}: a proposal merges into a category of its own group",
            group.id()
        )));
    }
    if into.ends_with("/other") {
        return Err(ProposalError::Refused(format!(
            "{into}: merging into other leaves the items where they are; use `categories reject`"
        )));
    }
    let reason = format!("category {category} merged into {into} (K.6)");
    let range = proposers(category, &reason);
    let items = crate::replay::items(ops.pipeline, ops.pool, &range).await?;
    let batched = items.len() > ops.batch_above;
    if batched {
        batch_ready(ops, category, items.len()).await?;
    }
    let now = ops.clock.now();
    let before = decision(ops.pool, category).await?;
    record(ops.pool, category, "merged", Some(into), items.len(), now).await?;
    let replayed = if batched {
        let understand = load_understand(ops.config_dir)?;
        crate::batch::submit(ops.pipeline, &understand, ops.pool, ops.client, &range, ops.clock)
            .await
            .map(Replayed::Batch)
            .map_err(ProposalError::from)
    } else {
        crate::replay::replay(ops.pipeline, ops.pool, &range, ops.clock)
            .await
            .map(|reset| Replayed::Now { reset })
            .map_err(ProposalError::from)
    };
    let replayed = match replayed {
        Ok(replayed) => replayed,
        Err(err) => {
            restore(ops.pool, category, before, now).await;
            return Err(err);
        }
    };
    Ok(Approved {
        written: false,
        items: items.len(),
        replayed,
        still_proposing: proposing(ops.pool, category).await?,
    })
}

/// Rejects a proposal: only recorded, so it isn't listed again. Its items stay under their
/// group's `other`. Refused for a category `list` has (approved) or that nothing proposed.
pub async fn reject(
    pool: &PgPool,
    list: &Categories,
    category: &str,
    now: DateTime<Utc>,
) -> Result<(), ProposalError> {
    decidable(pool, list, category).await?;
    let items = proposing(pool, category).await?;
    record(
        pool,
        category,
        "rejected",
        None,
        usize::try_from(items).unwrap_or(0),
        now,
    )
    .await?;
    Ok(())
}

/// A recurring kind of flagged item no spam pattern caught.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlaggedSignature {
    pub signature: String,
    pub category: String,
    pub items: i64,
    pub last: DateTime<Utc>,
    /// The newest one's summary.
    pub sample: String,
}

impl std::fmt::Display for FlaggedSignature {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{:>5}  {:<14} {}  last {}\n       {}",
            self.items,
            self.category,
            self.signature,
            self.last.to_rfc3339(),
            self.sample
        )
    }
}

/// The signatures of items the LLM filed under `flagged/*` in the `days` before `now` (so
/// no spam pattern of the gate caught them, and no rule decided them), with at least
/// `min_items` items, most first.
pub async fn flagged(
    pool: &PgPool,
    now: DateTime<Utc>,
    days: i64,
    min_items: i64,
) -> Result<Vec<FlaggedSignature>, sqlx::Error> {
    type Row = (String, String, i64, DateTime<Utc>, String);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT u.signature, u.category, count(*), max(u.understood_at),
                (array_agg(coalesce(u.summary, '') ORDER BY u.understood_at DESC, u.raw_item_id DESC))[1]
           FROM pipeline.understandings u
          WHERE u.category LIKE 'flagged/%' AND u.decided_by LIKE 'llm:%'
            AND u.understood_at > $1 AND u.understood_at <= $2
          GROUP BY u.signature, u.category HAVING count(*) >= $3
          ORDER BY count(*) DESC, u.signature, u.category",
    )
    .bind(now - Duration::days(days))
    .bind(now)
    .bind(min_items)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(signature, category, items, last, sample)| FlaggedSignature {
            signature,
            category,
            items,
            last,
            sample,
        })
        .collect())
}
