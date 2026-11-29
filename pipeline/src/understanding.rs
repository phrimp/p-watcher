//! The understand task's output (pipeline spec, "Decision engine": `understand`), in the
//! shape of the golden set's labels, so rules, reviewers, the LLM and the golden set all
//! speak one format. Whoever decides, the output is checked here before it is used.
//!
//! The answer of `understand/5` (docs/specs/categories.md, "The understand answer"):
//! - `group` and `category`, an id of the list (`config/categories.yaml`,
//!   [`crate::categories`]): its form, and that it is in the group, are checked here; the
//!   stage checks it is in the list in force. An answer without a group (`understand/4`
//!   and older, rules, older examples and labels) is in its category's group. An old bare
//!   id (`traffic`) is read as `news/traffic`, so what is stored is always `group/name`.
//! - `proposed_category`: null, or a new category of the same group proposed by an answer
//!   that files the item under its group's `other` because nothing fits.
//! - `people` ([`crate::people::Person`]): required (possibly empty) for `whats_on`,
//!   `classified` and `flagged`, empty or absent for `news`. Contacts name masked values by
//!   their token; [`Understanding::check_tokens`] checks every token is the item's.

use serde::{Deserialize, Serialize};

use crate::categories::Group;
use crate::people::Person;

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

/// A category an answer proposes because none in the list fits (the item is filed under
/// its group's `other` meanwhile): `slug` becomes `<group>/<slug>` once approved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    pub slug: String,
    pub label_vi: String,
    pub label_en: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Answer")]
pub struct Understanding {
    pub group: Group,
    pub category: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposed_category: Option<Proposal>,
    pub summary: String,
    pub mentions: Vec<Mention>,
    pub status: String,
    pub needs_location: bool,
    /// `None`: the answer has no `people` (a news answer, or one from before
    /// `understand/5`); a news answer's empty list is read as `None`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub people: Option<Vec<Person>>,
}

/// The answer as written: the group may be left out.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    #[serde(default)]
    group: Option<String>,
    #[serde(deserialize_with = "crate::categories::deserialize_id")]
    category: String,
    #[serde(default)]
    proposed_category: Option<Proposal>,
    summary: String,
    mentions: Vec<Mention>,
    status: String,
    needs_location: bool,
    #[serde(default)]
    people: Option<Vec<Person>>,
}

impl TryFrom<Answer> for Understanding {
    type Error = String;

    fn try_from(answer: Answer) -> Result<Understanding, String> {
        let in_category = crate::categories::check_id(&answer.category)?;
        let group = match answer.group.as_deref() {
            None => in_category,
            Some(id) => {
                let group = Group::from_id(id).ok_or_else(|| {
                    let known: Vec<&str> = Group::ALL.iter().map(|g| g.id()).collect();
                    format!("group {id:?} is not one of {}", known.join(", "))
                })?;
                if group != in_category {
                    return Err(format!(
                        "category {:?} is not in the group {id:?}",
                        answer.category
                    ));
                }
                group
            }
        };
        let people = match answer.people {
            Some(people) if people.is_empty() && !group.people_required() => None,
            people => people,
        };
        Ok(Understanding {
            group,
            category: answer.category,
            proposed_category: answer.proposed_category,
            summary: answer.summary,
            mentions: answer.mentions,
            status: answer.status,
            needs_location: answer.needs_location,
            people,
        })
    }
}

#[derive(Debug, thiserror::Error)]
#[error("not a valid understand answer: {0}")]
pub struct AnswerError(pub String);

impl Understanding {
    /// Every contact token in `people` is one of the item's (`tokens`: the masking of the
    /// item and its contexts that the answer was given on).
    pub fn check_tokens(&self, tokens: &crate::normalize::TokenMap) -> Result<(), String> {
        let Some(people) = &self.people else {
            return Ok(());
        };
        crate::people::resolve(people, &[], tokens)
            .map(|_| ())
            .map_err(|err| format!("people: {err}"))
    }

    /// An answer (a reviewer's, the LLM's) as JSON, parsed and checked.
    pub fn from_answer(value: &serde_json::Value) -> Result<Understanding, AnswerError> {
        let understanding: Understanding =
            serde_json::from_value(value.clone()).map_err(|err| AnswerError(err.to_string()))?;
        understanding.check().map_err(AnswerError)?;
        Ok(understanding)
    }

    /// The fields' values are from their lists (the category in the `group/name` form of
    /// its group), nothing required is blank, a proposal is for an item filed under its
    /// group's `other`, and `people` is given exactly for the groups that need it.
    pub fn check(&self) -> Result<(), String> {
        if crate::categories::check_id(&self.category)? != self.group {
            return Err(format!(
                "category {:?} is not in the group {:?}",
                self.category,
                self.group.id()
            ));
        }
        if let Some(proposal) = &self.proposed_category {
            let other = format!("{}/other", self.group.id());
            if self.category != other {
                return Err(format!(
                    "a proposed_category is for an item filed under {other}, not {:?}",
                    self.category
                ));
            }
            let id = format!("{}/{}", self.group.id(), proposal.slug);
            crate::categories::check_id(&id).map_err(|e| format!("proposed_category: {e}"))?;
            if proposal.slug == "other" {
                return Err("proposed_category: the slug can't be other".into());
            }
            if proposal.label_vi.trim().is_empty() || proposal.label_en.trim().is_empty() {
                return Err("proposed_category: both labels are needed".into());
            }
        }
        // A listing's or event's summary is published: no way to reach a person in it.
        if self.group != Group::News {
            if let Some(found) = crate::normalize::link_or_handle(&self.summary) {
                return Err(format!(
                    "the summary must not give a link or a handle ({found}): readers reach the post through its link"
                ));
            }
            if let Some(token) = crate::people::contact_token_in(&self.summary) {
                return Err(format!(
                    "the summary must not give a contact ({token}): readers reach the post through its link"
                ));
            }
        }
        match (&self.people, self.group.people_required()) {
            (None, true) => {
                return Err(format!(
                    "people must be given (possibly empty) for the group {:?}",
                    self.group.id()
                ));
            }
            (Some(people), false) if !people.is_empty() => {
                return Err(format!(
                    "people must be empty for the group {:?}",
                    self.group.id()
                ));
            }
            // Tokens are checked against the item: check_tokens.
            (Some(people), _) => crate::people::check(people).map_err(|e| format!("people: {e}"))?,
            (None, false) => {}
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
    /// "Validator"): category, status, needs_location, the same places in the same roles
    /// (folded, any order), the same people ([`Understanding::same_people`]) and the same
    /// proposed slug, if any (a rule never proposes, so it never agrees with an answer that
    /// does: K.6). The summary is free text and isn't compared.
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
            && self.same_people(other)
            && self.proposed_category.as_ref().map(|p| &p.slug)
                == other.proposed_category.as_ref().map(|p| &p.slug)
    }

    /// Whether two answers list the same people (categories slice K.6): each with the same
    /// name (folded), role and contacts (kind and value), in any order. No people and an
    /// empty list are the same.
    pub fn same_people(&self, other: &Understanding) -> bool {
        /// A person as compared: folded name, role, contacts (kind, value) sorted.
        type Compared<'a> = (String, &'a str, Vec<(&'a str, &'a str)>);
        fn people(u: &Understanding) -> Vec<Compared<'_>> {
            let mut found: Vec<_> = u
                .people
                .iter()
                .flatten()
                .map(|p| {
                    let mut contacts: Vec<(&str, &str)> = p
                        .contacts
                        .iter()
                        .map(|c| (c.kind.as_str(), c.value.trim()))
                        .collect();
                    contacts.sort_unstable();
                    contacts.dedup();
                    (crate::normalize::fold(p.name.trim()), p.role.as_str(), contacts)
                })
                .collect();
            found.sort();
            found
        }
        people(self) == people(other)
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
