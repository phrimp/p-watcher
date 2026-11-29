//! The human review queue (`pipeline.review_queue`): the end of the fallback chain.
//!
//! A stage that can't decide an item asks here ([`ask`]) and moves the item to `in_review`.
//! A person answers ([`answer`]): the answer is checked against the task's output, stored
//! as an example (`pipeline.examples`, decided by that person), and the item goes back to
//! the stage's input state, so the stage runs again and uses the answer.

use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgPool};

use crate::understanding::{AnswerError, Understanding};

#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct Question {
    pub id: i64,
    pub task: String,
    pub raw_item_id: i64,
    pub signature: String,
    pub input: serde_json::Value,
    pub reason: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, thiserror::Error)]
pub enum ReviewError {
    #[error("no open question {0}")]
    NoSuchQuestion(i64),
    #[error("task {0:?} has no answer format yet")]
    UnknownTask(String),
    #[error(transparent)]
    Answer(#[from] AnswerError),
    #[error("an answer needs who gave it (human:<name>)")]
    NoAuthor,
    #[error("the item can't be read: {0}")]
    Item(String),
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
}

/// A question for a person about one item.
#[derive(Debug, Clone, Copy)]
pub struct Ask<'a> {
    pub task: &'a str,
    pub raw_item_id: i64,
    pub signature: &'a str,
    /// What the reviewer sees.
    pub input: &'a serde_json::Value,
    /// Why no one else decided: no_rule, unsure, invalid, refused, budget, no_llm…
    pub reason: &'a str,
    /// The LLM's answer when it was unsure.
    pub suggestion: Option<&'a serde_json::Value>,
}

/// Asks a person about an item. A question already open for it is brought up to date
/// (a replay may see other candidates or text), keeping when it was first asked. Runs in
/// the stage's transaction.
pub async fn ask(conn: &mut PgConnection, question: Ask<'_>, now: DateTime<Utc>) -> Result<(), sqlx::Error> {
    let Ask {
        task,
        raw_item_id,
        signature,
        input,
        reason,
        suggestion,
    } = question;
    sqlx::query(
        "INSERT INTO pipeline.review_queue (task, raw_item_id, signature, input, reason, suggestion, created_at)
         VALUES ($1, $2, $3, $4, $5, $7, $6)
         ON CONFLICT (task, raw_item_id) WHERE answered_at IS NULL AND withdrawn_at IS NULL
         DO UPDATE SET signature = EXCLUDED.signature, input = EXCLUDED.input, reason = EXCLUDED.reason,
             suggestion = EXCLUDED.suggestion",
    )
    .bind(task)
    .bind(raw_item_id)
    .bind(signature)
    .bind(input)
    .bind(reason)
    .bind(now)
    .bind(suggestion)
    .execute(conn)
    .await?;
    Ok(())
}

/// The open questions of a task, oldest first.
pub async fn open(pool: &PgPool, task: &str, limit: i64) -> Result<Vec<Question>, ReviewError> {
    let rows: Vec<Question> = sqlx::query_as(
        "SELECT id, task, raw_item_id, signature, input, reason, created_at FROM pipeline.review_queue
          WHERE task = $1 AND answered_at IS NULL AND withdrawn_at IS NULL ORDER BY created_at, id LIMIT $2",
    )
    .bind(task)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// One open question.
pub async fn get(pool: &PgPool, id: i64) -> Result<Question, ReviewError> {
    let row: Option<Question> = sqlx::query_as(
        "SELECT id, task, raw_item_id, signature, input, reason, created_at FROM pipeline.review_queue
          WHERE id = $1 AND answered_at IS NULL AND withdrawn_at IS NULL",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    row.ok_or(ReviewError::NoSuchQuestion(id))
}

/// The input state of the stage that asks each task: where an answered item goes back to.
fn stage_input(task: &str) -> Option<&'static str> {
    match task {
        "understand" => Some("canonical"),
        "pick_candidate" => Some("understood"),
        "same_story" => Some("resolved"),
        _ => None,
    }
}

/// Records a person's answer: checked, stored as an example, and the item sent back to the
/// stage that asked, which then uses it.
pub async fn answer(
    pool: &PgPool,
    id: i64,
    answer: &serde_json::Value,
    decided_by: &str,
    now: DateTime<Utc>,
) -> Result<(), ReviewError> {
    // "human:<name>": a kind and a name, neither blank.
    match decided_by.split_once(':') {
        Some((kind, name)) if !kind.trim().is_empty() && !name.trim().is_empty() => {}
        _ => return Err(ReviewError::NoAuthor),
    }
    let mut tx = pool.begin().await?;
    let row: Option<(String, i64, String, serde_json::Value)> = sqlx::query_as(
        "SELECT task, raw_item_id, signature, input FROM pipeline.review_queue
          WHERE id = $1 AND answered_at IS NULL AND withdrawn_at IS NULL FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((task, raw_item_id, signature, input)) = row else {
        return Err(ReviewError::NoSuchQuestion(id));
    };
    let back_to = stage_input(&task).ok_or_else(|| ReviewError::UnknownTask(task.clone()))?;
    let checked = match task.as_str() {
        "understand" => {
            let understanding = Understanding::from_answer(answer)?;
            // The reviewer saw the masked text: the people's tokens must be the item's.
            let tokens = crate::stages::understand_tokens(&mut tx, raw_item_id)
                .await
                .map_err(|err| ReviewError::Item(err.to_string()))?;
            understanding.check_tokens(&tokens).map_err(AnswerError)?;
            serde_json::to_value(understanding).map_err(|e| AnswerError(e.to_string()))?
        }
        // {"answer": "candidate", "candidate": n} (n from the question's list), or
        // {"answer": "none"} / {"answer": "not_in_city"}.
        "pick_candidate" => {
            let offered = input["candidates"].as_array().map_or(0, Vec::len);
            serde_json::to_value(crate::resolve::Pick::from_answer(answer, offered).map_err(AnswerError)?)
                .map_err(|e| AnswerError(e.to_string()))?
        }
        // {"answer": "same"} or {"answer": "different"}: the item and the question's story.
        "same_story" => {
            serde_json::to_value(crate::assemble::Judgement::from_answer(answer).map_err(AnswerError)?)
                .map_err(|e| AnswerError(e.to_string()))?
        }
        other => return Err(ReviewError::UnknownTask(other.to_string())),
    };
    sqlx::query(
        "UPDATE pipeline.review_queue SET answered_at = $2, answer = $3, answered_by = $4 WHERE id = $1",
    )
    .bind(id)
    .bind(now)
    .bind(&checked)
    .bind(decided_by)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO pipeline.examples (task, raw_item_id, signature, output, decided_by, created_at)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(&task)
    .bind(raw_item_id)
    .bind(&signature)
    .bind(&checked)
    .bind(decided_by)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE pipeline.item_states SET state = $2, attempts = 0, transient_failures = 0, retry_at = NULL, last_error = NULL, updated_at = $3
          WHERE raw_item_id = $1 AND state = 'in_review'",
    )
    .bind(raw_item_id)
    .bind(back_to)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Closes the item's open question without an answer: something else decided it (a rule,
/// after a replay). Runs in the stage's transaction.
pub async fn withdraw(
    conn: &mut PgConnection,
    task: &str,
    raw_item_id: i64,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE pipeline.review_queue SET withdrawn_at = $3
          WHERE task = $1 AND raw_item_id = $2 AND answered_at IS NULL AND withdrawn_at IS NULL",
    )
    .bind(task)
    .bind(raw_item_id)
    .bind(now)
    .execute(conn)
    .await?;
    Ok(())
}
