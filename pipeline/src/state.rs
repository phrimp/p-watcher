//! Item stage states (pipeline spec, "Stage runner"):
//! `new → normalized → accepted | quarantined | flagged` (flagged: a spam pattern matched;
//! it goes no further), `accepted → canonical | duplicate`,
//! `canonical → understood | in_review` (a person's answer sends it back to `canonical`),
//! `understood → resolved → assembled → published`; any state → `dead`.
//! (`published` is the stub publisher's output in the walking skeleton.)

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum State {
    New,
    Normalized,
    Accepted,
    Quarantined,
    /// Accepted as a `flagged/*` category by the gate: goes no further, never published.
    Flagged,
    Canonical,
    Duplicate,
    /// Waiting for a person's answer (the understand stage's fallback).
    InReview,
    Understood,
    Resolved,
    Assembled,
    Published,
    Dead,
}

impl State {
    pub const ALL: [State; 13] = [
        State::New,
        State::Normalized,
        State::Accepted,
        State::Quarantined,
        State::Flagged,
        State::Canonical,
        State::Duplicate,
        State::InReview,
        State::Understood,
        State::Resolved,
        State::Assembled,
        State::Published,
        State::Dead,
    ];

    /// The name stored in `pipeline.item_states.state`.
    pub fn as_str(self) -> &'static str {
        match self {
            State::New => "new",
            State::Normalized => "normalized",
            State::Accepted => "accepted",
            State::Quarantined => "quarantined",
            State::Flagged => "flagged",
            State::Canonical => "canonical",
            State::Duplicate => "duplicate",
            State::InReview => "in_review",
            State::Understood => "understood",
            State::Resolved => "resolved",
            State::Assembled => "assembled",
            State::Published => "published",
            State::Dead => "dead",
        }
    }
}

impl fmt::Display for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
