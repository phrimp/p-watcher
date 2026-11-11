//! What a stage is to the runner: a name and version (recorded on every item it handles),
//! one input state, the output states it may move an item to, and `process`.

use async_trait::async_trait;
use sqlx::PgConnection;

use crate::state::State;

/// The item a stage is asked to process: one inbox item version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Item {
    /// `ingest.raw_items.id`
    pub raw_item_id: i64,
    /// Failed attempts at this stage so far.
    pub attempts: i32,
    /// The run's time, from the runner's clock: stages stamp their outputs with it.
    pub now: chrono::DateTime<chrono::Utc>,
}

/// Why a stage couldn't process an item. The runner records it and retries the item.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct StageError(pub String);

impl StageError {
    pub fn new(message: impl Into<String>) -> StageError {
        StageError(message.into())
    }
}

impl From<sqlx::Error> for StageError {
    fn from(err: sqlx::Error) -> StageError {
        StageError(format!("database: {err}"))
    }
}

#[async_trait]
pub trait Stage: Send + Sync {
    fn name(&self) -> &str;
    fn version(&self) -> &str;
    fn input(&self) -> State;
    fn outputs(&self) -> &[State];

    /// Process one item inside the runner's transaction (`conn`): write the stage's output
    /// keyed by the item, and return the state to move it to (one of `outputs`). Whatever
    /// it wrote is rolled back if it returns an error or panics.
    async fn process(&self, conn: &mut PgConnection, item: &Item) -> Result<State, StageError>;
}
