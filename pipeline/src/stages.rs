//! The walking skeleton's stages: each moves an item on unchanged. Slices 2.2–2.11 replace
//! them one by one with the real stages.

use async_trait::async_trait;
use sqlx::PgConnection;

use crate::stage::{Item, Stage, StageError};
use crate::state::State;

pub const STUB_VERSION: &str = "stub-1";

/// A stage that writes nothing and moves every item to its one output state.
pub struct PassThrough {
    name: &'static str,
    input: State,
    output: [State; 1],
}

impl PassThrough {
    pub fn new(name: &'static str, input: State, output: State) -> PassThrough {
        PassThrough {
            name,
            input,
            output: [output],
        }
    }
}

#[async_trait]
impl Stage for PassThrough {
    fn name(&self) -> &str {
        self.name
    }

    fn version(&self) -> &str {
        STUB_VERSION
    }

    fn input(&self) -> State {
        self.input
    }

    fn outputs(&self) -> &[State] {
        &self.output
    }

    async fn process(&self, _conn: &mut PgConnection, _item: &Item) -> Result<State, StageError> {
        Ok(self.output[0])
    }
}

/// The stage list in pipeline order, all stubs.
pub fn skeleton() -> Vec<PassThrough> {
    vec![
        PassThrough::new("normalize", State::New, State::Normalized),
        PassThrough::new("gate", State::Normalized, State::Accepted),
        PassThrough::new("dedupe", State::Accepted, State::Canonical),
        PassThrough::new("understand", State::Canonical, State::Understood),
        PassThrough::new("resolve", State::Understood, State::Resolved),
        PassThrough::new("assemble", State::Resolved, State::Assembled),
        PassThrough::new("publish", State::Assembled, State::Published),
    ]
}
