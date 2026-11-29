//! What the story assembler decides without the database (pipeline spec, "Story
//! assembler"): its settings (`config/stories.yaml`; the lifetimes and time windows are per
//! category, in `config/categories.yaml`), the text similarity of two items, and
//! a story's lifecycle, worked out from its members alone, so a story reads the same
//! whatever order its items arrived or were replayed in.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::categories::{Group, LEGACY_IDS, LifetimeFrom, check_id, from_legacy};
use crate::config::{ConfigFileError, decode_yaml, settings_hash};

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Band {
    /// At or above: the same story.
    pub same: f64,
    /// Below: a new story. In between: `same_story` decides.
    pub new: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Similarity {
    pub members_compared: u32,
    pub placed: Band,
    pub city: Band,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct File {
    version: u32,
    near_m: f64,
    compatible: Vec<Vec<String>>,
    similarity: Similarity,
}

#[derive(Debug, Clone)]
pub struct StorySettings {
    pub near_m: f64,
    compatible: Vec<Vec<String>>,
    pub similarity: Similarity,
    /// Hash of the parsed settings, for the stage version.
    pub hash: String,
}

#[derive(Debug, thiserror::Error)]
pub enum StoriesConfigError {
    #[error(transparent)]
    File(#[from] ConfigFileError),
    #[error("cannot read {path}: {source}")]
    Read { path: PathBuf, source: std::io::Error },
    #[error("{path}: {problem}")]
    Invalid { path: PathBuf, problem: String },
}

impl StorySettings {
    pub fn from_file(path: &Path) -> Result<StorySettings, StoriesConfigError> {
        let bytes = std::fs::read(path).map_err(|source| StoriesConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        StorySettings::from_bytes(path, bytes)
    }

    /// `path` only names the file in errors.
    pub fn from_bytes(path: &Path, bytes: Vec<u8>) -> Result<StorySettings, StoriesConfigError> {
        let file: File = decode_yaml(path, bytes)?;
        let invalid = |problem: String| StoriesConfigError::Invalid {
            path: path.to_path_buf(),
            problem,
        };
        if file.version != 1 {
            return Err(invalid("version must be 1".into()));
        }
        if !(file.near_m.is_finite() && file.near_m >= 0.0) {
            return Err(invalid("near_m must be 0 or more".into()));
        }
        // Only news stories take more than one item. That each id is in the category list
        // is checked by the stage, which has both files.
        for group in &file.compatible {
            for id in group {
                match check_id(id) {
                    Ok(Group::News) => {}
                    Ok(_) => return Err(invalid(format!("compatible: {id:?} is not a news category"))),
                    Err(problem) => return Err(invalid(format!("compatible: {problem}"))),
                }
            }
        }
        for (name, band) in [("placed", file.similarity.placed), ("city", file.similarity.city)] {
            if !(0.0 <= band.new && band.new <= band.same && band.same <= 1.0) {
                return Err(invalid(format!("similarity.{name}: need 0 <= new <= same <= 1")));
            }
        }
        if file.similarity.members_compared == 0 {
            return Err(invalid("similarity.members_compared must be at least 1".into()));
        }
        let hash = settings_hash(path, &file, &[])?;
        Ok(StorySettings {
            near_m: file.near_m,
            compatible: file.compatible,
            similarity: file.similarity,
            hash,
        })
    }

    /// Every category `compatible` names, for checking them against the category list.
    pub fn compatible_ids(&self) -> impl Iterator<Item = &str> {
        self.compatible.iter().flatten().map(String::as_str)
    }

    /// The categories a story of `category` may take items of (itself included), each
    /// also as its old bare id when it is one of the 8 news ids of before the groups: a
    /// pipeline built before them may have stored stories that way.
    pub fn compatible(&self, category: &str) -> Vec<String> {
        let category = from_legacy(category);
        let mut all = vec![category.clone()];
        for group in self.compatible.iter().filter(|g| g.contains(&category)) {
            all.extend(group.iter().filter(|c| **c != category).cloned());
        }
        let bare: Vec<String> = all
            .iter()
            .filter_map(|id| id.strip_prefix("news/"))
            .filter(|name| LEGACY_IDS.contains(name))
            .map(String::from)
            .collect();
        all.extend(bare);
        all
    }
}

/// The character trigrams of a folded text (spaces collapsed, padded at both ends).
pub fn trigrams(folded: &str) -> HashSet<[char; 3]> {
    let chars: Vec<char> = std::iter::once(' ')
        .chain(
            folded
                .split_whitespace()
                .flat_map(|w| w.chars().chain(std::iter::once(' '))),
        )
        .collect();
    chars.windows(3).map(|w| [w[0], w[1], w[2]]).collect()
}

/// Jaccard similarity of two trigram sets: 0 (nothing shared) to 1.
pub fn similarity(a: &HashSet<[char; 3]>, b: &HashSet<[char; 3]>) -> f64 {
    let union = a.union(b).count();
    if union == 0 {
        return 0.0;
    }
    #[allow(clippy::cast_precision_loss)] // counts of trigrams: far below 2^52
    let ratio = a.intersection(b).count() as f64 / union as f64;
    ratio
}

/// One member of a story, as its lifecycle counts it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub raw_item_id: i64,
    pub time: DateTime<Utc>,
    pub source_id: String,
    pub trust: String,
    /// The understanding's status: info, planned, ongoing or resolved.
    pub status: String,
}

/// What a story's members say about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lifecycle {
    /// emerging, confirmed, updating or resolving (closed and expired come with time:
    /// `pipeline.story_state`).
    pub state: &'static str,
    pub first_seen: DateTime<Utc>,
    pub last_seen: DateTime<Utc>,
    pub confirmed_at: Option<DateTime<Utc>>,
    pub resolving_since: Option<DateTime<Utc>>,
    pub expires_at: DateTime<Utc>,
    pub sources: usize,
    pub official: bool,
}

/// The lifecycle of a story of a category in `group` (docs/specs/categories.md, "Story
/// assembly, lifetimes and publishing"): [`lifecycle`], with `reposts` (the times of the
/// members' duplicates) counting as reports outside news:
/// - `news`: reposts change nothing (they count as spread only);
/// - `classified`: a repost is its last report, so the listing lives its lifetime after it;
/// - `whats_on`: a repost is its last report too, but the event lives its lifetime after its
///   start: the earliest report (the answer gives no stated start or end yet).
pub fn story_lifecycle(
    group: Group,
    members: &[Member],
    reposts: &[DateTime<Utc>],
    lifetime: Duration,
) -> Option<Lifecycle> {
    let mut life = lifecycle(members, lifetime)?;
    if group == Group::News {
        return Some(life);
    }
    if let Some(latest) = reposts.iter().max() {
        life.last_seen = life.last_seen.max(*latest);
    }
    life.expires_at = match group.lifetime_from() {
        Some(LifetimeFrom::Start) => life.first_seen + lifetime,
        _ => life.resolving_since.unwrap_or(life.last_seen) + lifetime,
    };
    Some(life)
}

/// The lifecycle of a story of `category` from its members (at least one), in time order:
/// - confirmed once 2 independent sources (distinct sources) or 1 official source report it;
/// - updating once a report comes after that;
/// - resolving while its latest reports all say it is over (status `resolved`), since the
///   first of them;
/// - live until its lifetime after the last report, or after it started resolving.
pub fn lifecycle(members: &[Member], lifetime: Duration) -> Option<Lifecycle> {
    let mut sorted: Vec<&Member> = members.iter().collect();
    sorted.sort_by_key(|m| (m.time, m.raw_item_id));
    let first = sorted.first()?;
    let last = sorted.last()?;
    let mut seen = HashSet::new();
    let mut official = false;
    let mut confirmed: Option<usize> = None;
    for (i, m) in sorted.iter().enumerate() {
        seen.insert(m.source_id.as_str());
        official |= m.trust == "official";
        if confirmed.is_none() && (seen.len() >= 2 || official) {
            confirmed = Some(i);
        }
    }
    let resolved_tail = sorted.iter().rev().take_while(|m| m.status == "resolved").count();
    let resolving_since = (resolved_tail > 0).then(|| sorted[sorted.len() - resolved_tail].time);
    let state = match (resolving_since, confirmed) {
        (Some(_), _) => "resolving",
        (None, Some(i)) if i + 1 < sorted.len() => "updating",
        (None, Some(_)) => "confirmed",
        (None, None) => "emerging",
    };
    Some(Lifecycle {
        state,
        first_seen: first.time,
        last_seen: last.time,
        confirmed_at: confirmed.map(|i| sorted[i].time),
        resolving_since,
        expires_at: resolving_since.unwrap_or(last.time) + lifetime,
        sources: seen.len(),
        official,
    })
}
