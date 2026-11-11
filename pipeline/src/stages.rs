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

/// The normalize stage (slice 2.2): reads the inbox row, writes `pipeline.normalized_items`
/// (replacing any earlier output), and moves the item to `normalized`.
pub struct Normalize {
    normalizer: crate::normalize::Normalizer,
}

impl Normalize {
    pub fn new(normalizer: crate::normalize::Normalizer) -> Normalize {
        Normalize { normalizer }
    }
}

#[async_trait]
impl Stage for Normalize {
    fn name(&self) -> &str {
        "normalize"
    }

    fn version(&self) -> &str {
        self.normalizer.version()
    }

    fn input(&self) -> State {
        State::New
    }

    fn outputs(&self) -> &[State] {
        &[State::Normalized]
    }

    async fn process(&self, conn: &mut PgConnection, item: &Item) -> Result<State, StageError> {
        type Row = (
            Option<String>,
            Option<String>,
            Option<chrono::DateTime<chrono::Utc>>,
            chrono::DateTime<chrono::Utc>,
        );
        let (title, text, published_at, fetched_at): Row = sqlx::query_as(
            "SELECT title, text, published_at, fetched_at FROM ingest.raw_items WHERE id = $1",
        )
        .bind(item.raw_item_id)
        .fetch_one(&mut *conn)
        .await?;
        let out = self.normalizer.normalize(&crate::normalize::Input {
            title: title.as_deref(),
            text: text.as_deref(),
            published_at,
            fetched_at,
        });
        let admin_names = serde_json::to_value(&out.admin_names)
            .map_err(|err| StageError::new(format!("cannot encode the administrative names: {err}")))?;
        sqlx::query(
            "INSERT INTO pipeline.normalized_items (raw_item_id, display_text, expanded_text, folded_text,
                 hashtags, emojis, admin_names, flags, stage_version, normalized_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
             ON CONFLICT (raw_item_id) DO UPDATE SET
                 display_text = EXCLUDED.display_text, expanded_text = EXCLUDED.expanded_text,
                 folded_text = EXCLUDED.folded_text, hashtags = EXCLUDED.hashtags,
                 emojis = EXCLUDED.emojis, admin_names = EXCLUDED.admin_names, flags = EXCLUDED.flags,
                 stage_version = EXCLUDED.stage_version, normalized_at = EXCLUDED.normalized_at",
        )
        .bind(item.raw_item_id)
        .bind(&out.display_text)
        .bind(&out.expanded_text)
        .bind(&out.folded_text)
        .bind(&out.hashtags)
        .bind(&out.emojis)
        .bind(admin_names)
        .bind(out.flag_names())
        .bind(self.normalizer.version())
        .bind(item.now)
        .execute(&mut *conn)
        .await?;
        Ok(State::Normalized)
    }
}
