//! The pipeline: inbox items → read model (docs/specs/pipeline.md), in Rust
//! (docs/specs/pipeline-rust.md).
//!
//! Slice 2.1 (walking skeleton): the stage runner moves every inbox item version through
//! the stage states with stub stages, up to a stub published view.
//! - [`intake`] picks up new inbox versions;
//! - [`Pipeline`] runs the stages: claiming, advancing, retries, dead letter;
//! - [`replay`] resets ranges of items to a stage's input state;
//! - [`schema`] checks the database is migrated far enough for this build.

pub mod admin;
pub mod assemble;
pub mod backfill;
pub mod batch;
pub mod categories;
pub mod clock;
pub mod config;
pub mod context;
pub mod db;
pub mod dedupe;
pub mod engine;
pub mod eval;
pub mod fallback;
pub mod intake;
pub mod learner;
pub mod llm;
pub mod metrics;
pub mod normalize;
pub mod people;
pub mod places;
pub mod proposals;
pub mod publish;
pub mod quality;
pub mod reload;
pub mod replay;
pub mod resolve;
pub mod review;
pub mod rule_store;
pub mod rules;
pub mod runner;
pub mod schema;
pub mod signals;
pub mod sources;
pub mod stage;
pub mod stages;
pub mod state;
pub mod stories;
pub mod understanding;
pub mod urls;
pub mod work;

pub use runner::Pipeline;
pub use stage::{Done, Item, Stage, StageError};
pub use state::State;
