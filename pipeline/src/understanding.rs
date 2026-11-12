//! The understand task's output (pipeline spec, "Decision engine": `understand`), in the
//! shape of the golden set's labels, so rules, reviewers, the LLM and the golden set all
//! speak one format. Whoever decides, the output is checked here before it is used.

use serde::{Deserialize, Serialize};

pub const CATEGORIES: [&str; 8] = [
    "incident",
    "traffic",
    "utilities",
    "notice",
    "weather",
    "infrastructure",
    "community",
    "other",
];
/// info: news with no state; planned: announced for later; ongoing: happening; resolved: over.
pub const STATUSES: [&str; 4] = ["info", "planned", "ongoing", "resolved"];
/// site: a point; area: a ward, district or region; segment_start / segment_end: the ends
/// of a road stretch; reference: named but not where it happens.
pub const ROLES: [&str; 5] = ["site", "area", "segment_start", "segment_end", "reference"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mention {
    pub place: String,
    pub role: String,
    /// The district or ward the text gives with it, or empty.
    #[serde(default)]
    pub district: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Understanding {
    pub category: String,
    pub summary: String,
    pub mentions: Vec<Mention>,
    pub status: String,
    pub needs_location: bool,
}

#[derive(Debug, thiserror::Error)]
#[error("not a valid understand answer: {0}")]
pub struct AnswerError(pub String);

impl Understanding {
    /// An answer (a reviewer's, the LLM's) as JSON, parsed and checked.
    pub fn from_answer(value: &serde_json::Value) -> Result<Understanding, AnswerError> {
        let understanding: Understanding =
            serde_json::from_value(value.clone()).map_err(|err| AnswerError(err.to_string()))?;
        understanding.check().map_err(AnswerError)?;
        Ok(understanding)
    }

    /// The fields' values are from their lists, and nothing required is blank.
    pub fn check(&self) -> Result<(), String> {
        if !CATEGORIES.contains(&self.category.as_str()) {
            return Err(format!(
                "category {:?} is not one of {}",
                self.category,
                CATEGORIES.join(", ")
            ));
        }
        if !STATUSES.contains(&self.status.as_str()) {
            return Err(format!(
                "status {:?} is not one of {}",
                self.status,
                STATUSES.join(", ")
            ));
        }
        if self.summary.trim().is_empty() {
            return Err("summary must not be blank".into());
        }
        for mention in &self.mentions {
            if mention.place.trim().is_empty() {
                return Err("a mention's place must not be blank".into());
            }
            if !ROLES.contains(&mention.role.as_str()) {
                return Err(format!(
                    "mention role {:?} is not one of {}",
                    mention.role,
                    ROLES.join(", ")
                ));
            }
        }
        Ok(())
    }
}

impl Understanding {
    /// Whether two answers agree on what the learning loop compares (pipeline spec,
    /// "Validator"): category, status, needs_location, and the same places in the same
    /// roles (folded, any order). The summary is free text and isn't compared.
    pub fn agrees(&self, other: &Understanding) -> bool {
        let places = |u: &Understanding| {
            let mut found: Vec<(String, String)> = u
                .mentions
                .iter()
                .map(|m| (crate::normalize::fold(m.place.trim()), m.role.clone()))
                .collect();
            found.sort();
            found
        };
        self.category == other.category
            && self.status == other.status
            && self.needs_location == other.needs_location
            && places(self) == places(other)
    }

    /// Whether two answers have the same shape (what the learner groups on): category,
    /// status, needs_location and the mentions' roles.
    pub fn same_shape(&self, other: &Understanding) -> bool {
        fn roles(u: &Understanding) -> Vec<&str> {
            let mut roles: Vec<&str> = u.mentions.iter().map(|m| m.role.as_str()).collect();
            roles.sort_unstable();
            roles
        }
        self.category == other.category
            && self.status == other.status
            && self.needs_location == other.needs_location
            && roles(self) == roles(other)
    }
}
