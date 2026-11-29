//! What a stage is to the runner: a name and version (recorded on every item it handles),
//! one input state, the output states it may move an item to, and `process`.

use async_trait::async_trait;
use sqlx::PgConnection;

use crate::state::State;

/// The item a stage is asked to process: one inbox item version.
#[derive(Debug, Clone)]
pub struct Item {
    /// `ingest.raw_items.id`
    pub raw_item_id: i64,
    /// Failed attempts at this stage so far.
    pub attempts: i32,
    /// The run's time, from the runner's clock: stages stamp their outputs with it.
    pub now: chrono::DateTime<chrono::Utc>,
    /// For writes that must outlive the stage's transaction (such as the record of a paid
    /// API call, kept even when the item fails afterwards). Everything about the item itself
    /// goes through the stage's connection.
    pub pool: sqlx::PgPool,
}

/// Why a stage couldn't process an item. The runner records it and retries the item; a
/// failure counts toward the item's attempts unless it is `transient` (an outside service
/// down or rate limiting: the item is just tried again later).
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct StageError {
    pub message: String,
    pub transient: bool,
}

impl StageError {
    pub fn new(message: impl Into<String>) -> StageError {
        StageError {
            message: message.into(),
            transient: false,
        }
    }

    /// A failure of something outside the item: retried later, never counted toward dead.
    pub fn transient(message: impl Into<String>) -> StageError {
        StageError {
            message: message.into(),
            transient: true,
        }
    }
}

impl From<sqlx::Error> for StageError {
    fn from(err: sqlx::Error) -> StageError {
        StageError::new(format!("database: {err}"))
    }
}

/// What a stage did with an item: the state to move it to, and the version of the stage
/// (its code and settings) that decided it, as recorded in the item's lineage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Done {
    pub to: State,
    pub version: String,
}

impl Done {
    pub fn new(to: State, version: impl Into<String>) -> Done {
        Done {
            to,
            version: version.into(),
        }
    }
}

#[async_trait]
pub trait Stage: Send + Sync {
    fn name(&self) -> &str;
    /// The version in force now. It may change while running (a stage whose settings
    /// reload); the version recorded on an item is the one its `process` returns.
    fn version(&self) -> String;
    fn input(&self) -> State;
    fn outputs(&self) -> &[State];

    /// What the stage keeps up to date apart from its items, run when its worker finds no
    /// item ready (a worker starts that way). Errors are the stage's to log: nothing fails.
    async fn idle(&self, _pool: &sqlx::PgPool, _now: chrono::DateTime<chrono::Utc>) {}

    /// Process one item inside the runner's transaction (`conn`): write the stage's output
    /// keyed by the item, and return the state to move it to (one of `outputs`) with the
    /// version that decided it. Whatever it wrote is rolled back if it returns an error or
    /// panics.
    async fn process(&self, conn: &mut PgConnection, item: &Item) -> Result<Done, StageError>;
}
