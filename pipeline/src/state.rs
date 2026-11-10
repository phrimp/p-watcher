//! Item stage states (pipeline spec, "Stage runner"):
//! `new → normalized → accepted | quarantined`, `accepted → canonical | duplicate`,
//! `canonical → understood → resolved → assembled → published`; any state → `dead`.
//! (`published` is the stub publisher's output in the walking skeleton.)

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum State {
    New,
    Normalized,
    Accepted,
    Quarantined,
    Canonical,
    Duplicate,
    Understood,
    Resolved,
    Assembled,
    Published,
    Dead,
}

impl State {
    pub const ALL: [State; 11] = [
        State::New,
        State::Normalized,
        State::Accepted,
        State::Quarantined,
        State::Canonical,
        State::Duplicate,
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
            State::Canonical => "canonical",
            State::Duplicate => "duplicate",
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
