//! Batch replays (pipeline spec, "LLM adapter": batch replays; slice 2.13): a replay of
//! `understand` whose LLM questions go through the Message Batches API at a share of the
//! price (`batch.price_share` in llm.yaml), for re-processing history after a prompt or
//! model change. Live items always use the normal API.
//!
//! - [`submit`]: the items the replay would reset that the stage would ask the LLM about
//!   (no person's answer, no rule, no sure answer to this model and prompt yet), each
//!   asked exactly as the stage would ask it ([`crate::stages::Understand::question`]), in
//!   one batch; nothing is reset yet. With no question to ask, the replay runs at once. A
//!   range open at its end is closed at sending. The batch is refused if the day's spending
//!   plus its estimated cost ([`cost_basis`]: the live calls' average for the prompt
//!   asked, at the batch price) passes the daily cap; its cost is recorded on the day it is
//!   collected.
//! - [`collect`]: for each batch sent, when it has ended: its results are read, every
//!   call is recorded in `llm_calls` (task `understand-batch`, its batch, its cost at the
//!   batch price) with the outcome the stage's checks give, and then the range is reset.
//!   The stage then finds each item's answer by its question's hash and checks it as a live
//!   answer (the same validation, the threshold in force): a sure answer decides the item,
//!   an unsure one goes to a person as a suggestion, and a refused, invalid or failed one
//!   is asked live (with the refusal fallback and the retry a batch can't give).
//!
//! A range may name a part of the categories backfill ([`crate::replay::Selection`], K.5):
//! it replays from that part's stage (the gate, the duplicate detector or understand) and
//! only that part's items; the questions are still the understand stage's, asked as it
//! would ask them now. The part is kept with the batch, so `collect` replays the same items.

use chrono::{DateTime, Utc};
use sqlx::PgPool;

use crate::clock::Clock;
use crate::llm::{CallError, ClaudeClient, LlmSettings, LlmState, Reply};
use crate::replay::{ReplayError, ReplayRange};
use crate::runner::Pipeline;
use crate::stages::Understand;

/// The Message Batches API's limit on requests per batch.
pub const MAX_REQUESTS: usize = 100_000;
/// The task batch calls are recorded under in `llm_calls`.
pub const BATCH_TASK: &str = "understand-batch";

/// Why a batch replay could not be sent or collected.
#[derive(Debug, thiserror::Error)]
pub enum BatchError {
    #[error(
        "batch replays run the understand stage only, or a subset's own stage (a part of the categories backfill; asked: {0})"
    )]
    Stage(String),
    #[error("batch {batch}: unknown selection {selection:?} (a backfill part, or proposers:<category>)")]
    Selection { batch: String, selection: String },
    #[error("the LLM is off: {0}")]
    LlmOff(String),
    #[error("llm.yaml has no batch section (batch.price_share): batch replays are off")]
    NoBatchSettings,
    #[error(
        "today's LLM spending ({spent:.4} US$) and the batch's estimated cost ({estimate:.4} US$) pass the daily cap ({cap} US$)"
    )]
    Budget { spent: f64, estimate: f64, cap: f64 },
    #[error(
        "{items} items of the range are in batches not collected yet ({batches}): collect them first, or replay another range"
    )]
    Pending { items: usize, batches: String },
    #[error("another batch replay is being sent now: try again when it is done")]
    Busy,
    #[error("cannot read config/llm.yaml: {0}")]
    Settings(String),
    #[error("{0} questions: more than one batch takes ({MAX_REQUESTS}); replay a shorter range")]
    TooMany(usize),
    #[error("item {raw_item_id}: {error}")]
    Item { raw_item_id: i64, error: String },
    #[error("Claude API: {0}")]
    Api(#[from] CallError),
    #[error("batch {batch}: {problem}")]
    Unrecorded { batch: String, problem: String },
    #[error(transparent)]
    Replay(#[from] ReplayError),
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
}

/// What [`submit`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Submitted {
    /// A batch was sent with this many questions; the replay waits for its answers.
    Sent { batch_id: String, requests: usize },
    /// No item needed the LLM: the replay ran at once and reset this many items.
    Replayed { reset: u64 },
}

/// The settings a batch needs: the LLM on, and a batch section (its price share).
fn settings(understand: &Understand, now: DateTime<Utc>) -> Result<(Box<LlmSettings>, f64), BatchError> {
    let state = understand
        .llm_settings(now)
        .ok_or_else(|| BatchError::LlmOff("no config/llm.yaml".into()))?;
    let settings = match state.as_ref() {
        LlmState::On(settings) => settings.clone(),
        LlmState::Off(why) => return Err(BatchError::LlmOff(why.clone())),
    };
    let share = settings.batch.ok_or(BatchError::NoBatchSettings)?.price_share;
    Ok((settings, share))
}

/// Sends the range's LLM questions as one batch (see the module documentation). One
/// submit at a time (a database advisory lock), so two can't both find the items free and
/// send them twice.
pub async fn submit(
    pipeline: &Pipeline,
    understand: &Understand,
    pool: &PgPool,
    client: &ClaudeClient,
    range: &ReplayRange<'_>,
    clock: &dyn Clock,
) -> Result<Submitted, BatchError> {
    // A backfill part replays from its own stage (checked with the range): its items come
    // to understand through the stages before it, and its questions are understand's.
    if range.selection.is_none() && range.stage != "understand" {
        return Err(BatchError::Stage(range.stage.to_string()));
    }
    crate::replay::check(range)?;
    let mut lock = pool.acquire().await?;
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtext($1))")
        .bind(SUBMIT_LOCK)
        .fetch_one(&mut *lock)
        .await?;
    if !locked {
        return Err(BatchError::Busy);
    }
    let submitted = submit_locked(pipeline, understand, pool, client, range, clock).await;
    let unlocked: Result<bool, sqlx::Error> = sqlx::query_scalar("SELECT pg_advisory_unlock(hashtext($1))")
        .bind(SUBMIT_LOCK)
        .fetch_one(&mut *lock)
        .await;
    match unlocked {
        Ok(true) => {}
        // The lock is the session's: closing the connection releases it anyway.
        Ok(false) => tracing::error!("the batch submit lock was not held when released"),
        Err(err) => {
            tracing::error!(%err, "cannot release the batch submit lock; closing its connection releases it");
            lock.detach();
        }
    }
    submitted
}

/// The advisory lock's name (hashed to its key).
const SUBMIT_LOCK: &str = "observe-pipeline batch submit";

async fn submit_locked(
    pipeline: &Pipeline,
    understand: &Understand,
    pool: &PgPool,
    client: &ClaudeClient,
    range: &ReplayRange<'_>,
    clock: &dyn Clock,
) -> Result<Submitted, BatchError> {
    let now = clock.now();
    let (settings, share) = settings(understand, now)?;
    // A range open at its end is closed now: items that come after the batch is sent are
    // the live workers', not this replay's.
    let range = &ReplayRange {
        until: Some(range.until.unwrap_or(now)),
        ..range.clone()
    };
    let items = crate::replay::items(pipeline, pool, range).await?;
    // An item already in a batch not collected yet: its question is paid for (or will be).
    let pending = waiting(pool, &items).await?;
    if !pending.is_empty() {
        return Err(BatchError::Pending {
            items: pending.iter().map(|(_, n)| n).sum(),
            batches: pending
                .into_iter()
                .map(|(id, _)| id)
                .collect::<Vec<_>>()
                .join(", "),
        });
    }
    let mut questions = Vec::new();
    {
        let mut conn = pool.acquire().await?;
        for raw_item_id in items {
            let question = understand
                .question(&mut conn, &settings, raw_item_id, now)
                .await
                .map_err(|err| BatchError::Item {
                    raw_item_id,
                    error: err.to_string(),
                })?;
            if let Some(question) = question {
                questions.push((raw_item_id, question));
            }
        }
    }
    if questions.is_empty() {
        let reset = crate::replay::replay(pipeline, pool, range, clock).await?;
        return Ok(Submitted::Replayed { reset });
    }
    if questions.len() > MAX_REQUESTS {
        return Err(BatchError::TooMany(questions.len()));
    }
    // The day's cap: what is spent (with the estimates of the day's batches not collected
    // yet), plus what this batch will cost at the average of the model's latest live calls
    // (with none to go by, only what is spent counts). Its calls are recorded on this day.
    let spent = crate::llm::spent_today(pool, now).await?;
    let basis = cost_basis(pool, &settings.understand.model, &settings.understand_version()).await?;
    match &basis {
        // A plain replay may go on without one (only what is spent counts); the backfill
        // refuses before it gets here.
        None => tracing::warn!(
            model = settings.understand.model,
            "no live calls of this model to estimate the batch's cost from"
        ),
        Some(basis) if basis.from_older_prompts => {
            tracing::warn!(%basis, "batch estimate from older prompts' calls")
        }
        Some(_) => {}
    }
    #[allow(clippy::cast_precision_loss)] // at most MAX_REQUESTS questions
    let estimate = basis.map_or(0.0, |b| b.per_question_usd) * share * questions.len() as f64;
    if spent >= settings.daily_spend_cap_usd || spent + estimate > settings.daily_spend_cap_usd {
        return Err(BatchError::Budget {
            spent,
            estimate,
            cap: settings.daily_spend_cap_usd,
        });
    }
    let requests: Vec<(String, serde_json::Value)> = questions
        .iter()
        .map(|(id, q)| (custom_id(*id), q.request.clone()))
        .collect();
    let batch = client.create_batch(&settings, &requests).await?;
    // The batch is sent (and will be billed): a failure to note it is reported with its id.
    let unrecorded = |err: sqlx::Error| BatchError::Unrecorded {
        batch: batch.id.clone(),
        problem: format!("sent, but not recorded ({err}); cancel it in the Console or record it by hand"),
    };
    let mut tx = pool.begin().await.map_err(unrecorded)?;
    sqlx::query(
        "INSERT INTO pipeline.llm_batches (id, task, model, prompt_version, stage, source_id, since, until, reason,
             requests, state, submitted_at, price_share, estimate_usd, selection)
         VALUES ($1, 'understand', $2, $3, $4, $5, $6, $7, $8, $9, 'submitted', $10, $11, $12, $13)",
    )
    .bind(&batch.id)
    .bind(&settings.understand.model)
    .bind(settings.understand_version())
    .bind(range.stage)
    .bind(range.source_id)
    .bind(range.since)
    .bind(range.until)
    .bind(range.reason.trim())
    // At most MAX_REQUESTS, checked above: it fits.
    .bind(i32::try_from(questions.len()).unwrap_or(i32::MAX))
    .bind(now)
    .bind(share)
    .bind(estimate)
    .bind(range.selection.map(|s| s.name()))
    .execute(&mut *tx)
    .await
    .map_err(unrecorded)?;
    for (raw_item_id, question) in &questions {
        sqlx::query(
            "INSERT INTO pipeline.batch_requests (batch_id, raw_item_id, request_hash, item_texts)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(&batch.id)
        .bind(raw_item_id)
        .bind(&question.hash)
        .bind(serde_json::json!(question.item_texts))
        .execute(&mut *tx)
        .await
        .map_err(unrecorded)?;
    }
    tx.commit().await.map_err(unrecorded)?;
    tracing::info!(
        batch = batch.id,
        requests = questions.len(),
        estimate,
        reason = range.reason,
        "batch replay sent"
    );
    Ok(Submitted::Sent {
        batch_id: batch.id,
        requests: questions.len(),
    })
}

/// The live calls of a prompt it takes before their own average is the estimate.
pub const COST_BASIS_CALLS: i64 = 20;
/// Until then, older prompts' average stands in, raised by this much: a new prompt's answer
/// is longer (`understand/5` adds people and proposals).
pub const OLDER_PROMPT_FACTOR: f64 = 1.5;

/// What one understand question is estimated to cost live, and what that comes from.
#[derive(Debug, Clone, PartialEq)]
pub struct CostBasis {
    /// At the live price.
    pub per_question_usd: f64,
    /// The prompt asked (`understand/5`).
    pub prompt_version: String,
    /// How many live calls the average is of (at most 200, the latest).
    pub calls: i64,
    /// From older prompts' calls, times [`OLDER_PROMPT_FACTOR`]: the prompt asked had fewer
    /// than [`COST_BASIS_CALLS`].
    pub from_older_prompts: bool,
}

impl std::fmt::Display for CostBasis {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.from_older_prompts {
            write!(
                f,
                "{:.5} US$ a question live: fewer than {COST_BASIS_CALLS} live calls of {}, so older prompts' average over {} calls × {OLDER_PROMPT_FACTOR}",
                self.per_question_usd, self.prompt_version, self.calls
            )
        } else {
            write!(
                f,
                "{:.5} US$ a question live: the average of {} live calls of {}",
                self.per_question_usd, self.calls, self.prompt_version
            )
        }
    }
}

/// The cost basis of a batch (or the backfill) asking `prompt_version` with `model`: the
/// average of the latest 200 live understand calls of that model and prompt that didn't fail,
/// once there are [`COST_BASIS_CALLS`]; before that, the average of the model's calls of other
/// prompts times [`OLDER_PROMPT_FACTOR`]; with none of those, the prompt's own few; with no
/// call at all, `None`.
pub async fn cost_basis(
    pool: &PgPool,
    model: &str,
    prompt_version: &str,
) -> Result<Option<CostBasis>, sqlx::Error> {
    let average = |own: bool| {
        sqlx::query_as::<_, (Option<f64>, i64)>(if own {
            "SELECT avg(cost_usd), count(*) FROM (SELECT cost_usd FROM pipeline.llm_calls
              WHERE task = 'understand' AND model = $1 AND prompt_version = $2 AND outcome <> 'error'
              ORDER BY called_at DESC LIMIT 200) c"
        } else {
            "SELECT avg(cost_usd), count(*) FROM (SELECT cost_usd FROM pipeline.llm_calls
              WHERE task = 'understand' AND model = $1 AND prompt_version <> $2 AND outcome <> 'error'
              ORDER BY called_at DESC LIMIT 200) c"
        })
        .bind(model)
        .bind(prompt_version)
        .fetch_one(pool)
    };
    let basis = |per_question_usd: f64, calls: i64, from_older_prompts: bool| CostBasis {
        per_question_usd,
        prompt_version: prompt_version.to_string(),
        calls,
        from_older_prompts,
    };
    let (own, own_calls) = average(true).await?;
    if let Some(own) = own
        && own_calls >= COST_BASIS_CALLS
    {
        return Ok(Some(basis(own, own_calls, false)));
    }
    let (older, older_calls) = average(false).await?;
    Ok(match (older, own) {
        (Some(older), _) => Some(basis(older * OLDER_PROMPT_FACTOR, older_calls, true)),
        (None, Some(own)) => Some(basis(own, own_calls, false)),
        (None, None) => None,
    })
}

/// A request's id in the batch: the item's.
fn custom_id(raw_item_id: i64) -> String {
    format!("item-{raw_item_id}")
}

/// The item a result's id names ([`custom_id`] read back).
fn item_of(custom_id: &str) -> Option<i64> {
    custom_id.strip_prefix("item-").and_then(|n| n.parse().ok())
}

/// Where a batch stands after [`collect`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Collected {
    /// Still being answered (in_progress or canceling).
    Waiting { batch_id: String, status: String },
    /// Answered (this many results stored), its calls recorded, and the range reset.
    Replayed {
        batch_id: String,
        answers: usize,
        reset: u64,
    },
    /// Not collected this time (tried again on the next collect), and why.
    Failed { batch_id: String, error: String },
}

/// A batch not replayed yet, as `pipeline.llm_batches` holds it.
#[derive(sqlx::FromRow)]
struct OpenBatch {
    id: String,
    stage: String,
    source_id: Option<String>,
    since: DateTime<Utc>,
    until: Option<DateTime<Utc>>,
    reason: String,
    /// The backfill part it is for (`None`: the whole range).
    selection: Option<String>,
    /// submitted | answered
    state: String,
    /// The price share when it was sent.
    price_share: f64,
    /// Its calls are recorded on the day it was sent, which its cost was capped against.
    submitted_at: DateTime<Utc>,
}

/// The batches not collected yet that ask about any of `items`: each one's id and how
/// many of the items it has.
pub async fn waiting(pool: &PgPool, items: &[i64]) -> Result<Vec<(String, usize)>, sqlx::Error> {
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT b.id, count(*) FROM pipeline.llm_batches b JOIN pipeline.batch_requests q ON q.batch_id = b.id
          WHERE b.state IN ('submitted', 'answered') AND q.raw_item_id = ANY($1)
          GROUP BY b.id ORDER BY b.id",
    )
    .bind(items)
    .fetch_all(pool)
    .await?;
    // Counts of rows: never negative.
    Ok(rows
        .into_iter()
        .map(|(id, n)| (id, usize::try_from(n).unwrap_or(0)))
        .collect())
}

/// Reads the answers of every batch sent that has ended, and runs its replay. One batch's
/// trouble doesn't hold up the others: it is reported and tried again next time. It needs
/// a valid `llm_yaml` (the API, the key, the prices), but neither the LLM on nor a batch
/// section: a batch sent is paid for, and is always read.
pub async fn collect(
    pipeline: &Pipeline,
    llm_yaml: &std::path::Path,
    pool: &PgPool,
    client: &ClaudeClient,
    clock: &dyn Clock,
) -> Result<Vec<Collected>, BatchError> {
    let open: Vec<OpenBatch> = sqlx::query_as(
        "SELECT id, stage, source_id, since, until, reason, selection, state, price_share, submitted_at FROM pipeline.llm_batches
          WHERE state IN ('submitted', 'answered') ORDER BY submitted_at, id",
    )
    .fetch_all(pool)
    .await?;
    if open.is_empty() {
        return Ok(Vec::new());
    }
    let bytes = std::fs::read(llm_yaml)
        .map_err(|err| BatchError::Settings(format!("{}: {err}", llm_yaml.display())))?;
    let settings =
        LlmSettings::from_bytes(llm_yaml, bytes).map_err(|err| BatchError::Settings(err.to_string()))?;
    let mut done = Vec::new();
    for batch in open {
        match collect_one(pipeline, pool, client, &settings, &batch, clock).await {
            Ok(collected) => done.push(collected),
            Err(err) => {
                tracing::error!(batch = batch.id, %err, "batch not collected; tried again on the next collect");
                done.push(Collected::Failed {
                    batch_id: batch.id,
                    error: err.to_string(),
                });
            }
        }
    }
    Ok(done)
}

async fn collect_one(
    pipeline: &Pipeline,
    pool: &PgPool,
    client: &ClaudeClient,
    settings: &LlmSettings,
    batch: &OpenBatch,
    clock: &dyn Clock,
) -> Result<Collected, BatchError> {
    let now = clock.now();
    let selection = match batch.selection.as_deref() {
        None => None,
        Some(name) => Some(
            crate::replay::Subset::parse(name).ok_or_else(|| BatchError::Selection {
                batch: batch.id.clone(),
                selection: name.to_string(),
            })?,
        ),
    };
    let mut answers = 0;
    if batch.state == "submitted" {
        let sent = client.batch(settings, &batch.id).await?;
        if sent.processing_status != "ended" {
            return Ok(Collected::Waiting {
                batch_id: batch.id.clone(),
                status: sent.processing_status,
            });
        }
        let results = client.batch_results(settings, &batch.id).await?;
        answers = record_results(pool, settings, batch, &results, now).await?;
    }
    // The range is reset after the answers are stored, so the stage finds them. Were the
    // state not written after the reset, the next collect would reset it again: harmless,
    // the answers stay.
    let reason = format!("{} (batch {})", batch.reason, batch.id);
    let range = ReplayRange {
        stage: &batch.stage,
        source_id: batch.source_id.as_deref(),
        since: batch.since,
        until: batch.until,
        reason: &reason,
        selection,
    };
    let reset = crate::replay::replay(pipeline, pool, &range, clock).await?;
    sqlx::query(
        "UPDATE pipeline.llm_batches SET state = 'replayed', replayed_at = $2, replayed_items = $3 WHERE id = $1",
    )
    .bind(&batch.id)
    .bind(now)
    // The replay refuses counts past i64 (ReplayError::TooMany): this one fits.
    .bind(i64::try_from(reset).unwrap_or(i64::MAX))
    .execute(pool)
    .await?;
    tracing::info!(
        batch = batch.id,
        answers,
        reset,
        "batch replay answered and replayed"
    );
    Ok(Collected::Replayed {
        batch_id: batch.id.clone(),
        answers,
        reset,
    })
}

/// Stores a batch's results and records each call, in one transaction (so a collect that
/// fails halfway records nothing twice). Calls are recorded as what the batch asked (its
/// model and prompt version), whatever llm.yaml says now. Returns how many were stored.
async fn record_results(
    pool: &PgPool,
    settings: &LlmSettings,
    batch: &OpenBatch,
    results: &[crate::llm::BatchResult],
    now: DateTime<Utc>,
) -> Result<usize, BatchError> {
    let batch_id = batch.id.as_str();
    let mut tx = pool.begin().await?;
    // Every item's texts at once, not a query per result line.
    let asked: Vec<(i64, serde_json::Value)> =
        sqlx::query_as("SELECT raw_item_id, item_texts FROM pipeline.batch_requests WHERE batch_id = $1")
            .bind(batch_id)
            .fetch_all(&mut *tx)
            .await?;
    let asked: std::collections::HashMap<i64, serde_json::Value> = asked.into_iter().collect();
    let (model, version): (String, String) =
        sqlx::query_as("SELECT model, prompt_version FROM pipeline.llm_batches WHERE id = $1")
            .bind(batch_id)
            .fetch_one(&mut *tx)
            .await?;
    if model != settings.understand.model || version != settings.understand_version() {
        tracing::warn!(
            batch = batch_id,
            asked = format!("{model}@{version}"),
            configured = format!("{}@{}", settings.understand.model, settings.understand_version()),
            "the batch asked another model or prompt than llm.yaml has now: the stage won't use its answers"
        );
    }
    let mut stored = 0;
    for line in results {
        let Some(raw_item_id) = item_of(&line.custom_id) else {
            tracing::error!(
                batch = batch_id,
                custom_id = line.custom_id,
                "a batch result for no item of ours: left out"
            );
            continue;
        };
        let texts = asked.get(&raw_item_id).cloned();
        let Some(texts) = texts else {
            tracing::error!(
                batch = batch_id,
                raw_item_id,
                "a batch result for an item the batch didn't ask about: left out"
            );
            continue;
        };
        let texts: Vec<String> = serde_json::from_value(texts).map_err(|err| BatchError::Item {
            raw_item_id,
            error: format!("stored item texts are unreadable: {err}"),
        })?;
        let (result, message, error) = match line.result["type"].as_str() {
            Some("succeeded") => ("succeeded", Some(line.result["message"].clone()), None),
            Some(kind @ ("canceled" | "expired")) => (kind, None, Some(kind.to_string())),
            Some("errored") => {
                let error = line.result["error"]["error"]["message"]
                    .as_str()
                    .or_else(|| line.result["error"]["message"].as_str())
                    .map_or_else(|| line.result["error"].to_string(), String::from);
                ("errored", None, Some(format!("errored: {error}")))
            }
            // A result type not documented when this was written: kept as an error with
            // the whole result, so it is seen, and the item is asked live.
            _ => {
                tracing::error!(batch = batch_id, raw_item_id, result = %line.result, "a batch result of an unknown type");
                ("errored", None, Some(format!("unknown result: {}", line.result)))
            }
        };
        let (outcome, problem) = match &message {
            Some(message) => {
                let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
                match crate::llm::parse_understanding(message, &refs) {
                    Reply::Answer(_, confidence)
                        if confidence >= settings.understand.confidence_threshold =>
                    {
                        ("ok", None)
                    }
                    Reply::Answer(..) => ("unsure", None),
                    Reply::Refused => ("refused", None),
                    Reply::Invalid(_, problem) => ("invalid", Some(problem)),
                }
            }
            None => ("error", error.clone()),
        };
        let response = message.as_ref().map(|body| crate::llm::Response {
            body: body.clone(),
            request_id: None,
        });
        let call = crate::llm::CallRecord {
            task: BATCH_TASK,
            raw_item_id: Some(raw_item_id),
            settings,
            model: &model,
            prompt_version: &version,
            response: response.as_ref(),
            // Answered within the batch's hours: no call latency to speak of.
            latency_ms: 0,
            outcome,
            error: problem.as_deref(),
            // On the day it was sent: what its cost was capped against.
            called_at: batch.submitted_at,
            batch: Some((batch_id, batch.price_share)),
        };
        crate::llm::record_call(&mut *tx, &call).await?;
        sqlx::query(
            "UPDATE pipeline.batch_requests SET result = $3, response = $4, error = $5
              WHERE batch_id = $1 AND raw_item_id = $2",
        )
        .bind(batch_id)
        .bind(raw_item_id)
        .bind(result)
        .bind(message)
        .bind(error)
        .execute(&mut *tx)
        .await?;
        stored += 1;
    }
    sqlx::query("UPDATE pipeline.llm_batches SET state = 'answered', answered_at = $2 WHERE id = $1")
        .bind(batch_id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(stored)
}

/// The batches sent, newest first, one line each: id, state, questions, the replay's
/// range and reason, and what the answers cost.
pub async fn list(pool: &PgPool, limit: i64) -> Result<Vec<String>, sqlx::Error> {
    type Row = (
        String,
        String,
        i32,
        Option<String>,
        DateTime<Utc>,
        Option<DateTime<Utc>>,
        String,
        Option<String>,
        DateTime<Utc>,
        f64,
    );
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT b.id, b.state, b.requests, b.source_id, b.since, b.until, b.reason, b.selection, b.submitted_at,
                coalesce((SELECT sum(cost_usd) FROM pipeline.llm_calls c WHERE c.batch_id = b.id), 0)
           FROM pipeline.llm_batches b ORDER BY b.submitted_at DESC, b.id DESC LIMIT $1",
    )
    .bind(limit)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(id, state, requests, source, since, until, reason, selection, submitted, cost)| {
                let until = until.map_or_else(|| "now".to_string(), |u| u.to_rfc3339());
                let part = selection.map_or_else(String::new, |s| format!(" ({s})"));
                format!(
                    "{id} {state} {requests} questions | {}{part} {}..{until} | sent {} | {cost:.4} US$ | {reason}",
                    source.as_deref().unwrap_or("every source"),
                    since.to_rfc3339(),
                    submitted.to_rfc3339(),
                )
            },
        )
        .collect())
}
